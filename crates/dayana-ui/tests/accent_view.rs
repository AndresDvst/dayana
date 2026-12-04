#![cfg(target_os = "linux")]
#![allow(clippy::expect_used)] // en pruebas, un fallo de preparación debe abortar con mensaje

//! W-P5 tanda 2 (RF-06.9, RF-06.4, RF-05, D-60, ADR-74), fase RED: el color de acento en la ventana
//! y su selector en Ajustes. Todo es puro, sin GTK (la VPS no tiene pantalla).
//!
//! Contrato nuevo de `dayana_ui` (módulo `view/accent.rs` + `view/settings.rs`; `tint_svg` cambia):
//! - `rgb_from_unit(r: f32, g: f32, b: f32) -> Rgb`
//! - `accent_css(accent: Rgb) -> String`
//! - `character_color(state: Option<&str>, accent: Rgb) -> String`
//! - `ACCENTS: [(Accent, &str); 6]`, `accent_index(Accent) -> Option<u32>`, `accent_at(u32) -> Option<Accent>`
//! - `accent_to_save(loaded: &SettingsSnapshot, now: &SettingsSnapshot) -> Option<Accent>`
//! - `SettingsSnapshot.accent: Accent`
//! - `tint_svg` admite cualquier `#RRGGBB` (ya no solo `STATE_COLORS`).

use dayana_common::accent::{Accent, Rgb, accent_for, contrast};
use dayana_common::ui_text::state_color;
use dayana_ui::{
    ACCENTS, SettingsSnapshot, accent_at, accent_choice, accent_css, accent_index, accent_to_apply,
    accent_to_save, character_color, rgb_from_unit, tint_svg,
};

const STYLE_CSS: &str = include_str!("../src/window/style.css");

const fn rgb(r: u8, g: u8, b: u8) -> Rgb {
    Rgb { r, g, b }
}

fn hex(text: &str) -> Rgb {
    Rgb::parse_hex(text).unwrap_or_else(|| panic!("hex válido: {text}"))
}

const BLACK: Rgb = rgb(0, 0, 0);

// ---------- rgb_from_unit (de `gdk::RGBA`) ----------

#[test]
fn rgb_from_unit_rounds_and_clamps() {
    assert_eq!(rgb_from_unit(0.0, 0.0, 0.0), rgb(0, 0, 0));
    assert_eq!(rgb_from_unit(1.0, 1.0, 1.0), rgb(255, 255, 255));
    // 0,5 * 255 = 127,5: redondea hacia arriba, no trunca.
    assert_eq!(rgb_from_unit(0.5, 0.5, 0.5), rgb(128, 128, 128));
    assert_eq!(rgb_from_unit(0.2, 0.4, 0.6), rgb(51, 102, 153));
    // Fuera de rango: recorta.
    assert_eq!(rgb_from_unit(-0.3, 1.7, 2.0), rgb(0, 255, 255));
    assert_eq!(
        rgb_from_unit(f32::NEG_INFINITY, f32::INFINITY, 0.0),
        rgb(0, 255, 0)
    );
    // NaN no es un canal: 0.
    assert_eq!(rgb_from_unit(f32::NAN, 1.0, f32::NAN), rgb(0, 255, 0));
    // Ida y vuelta con el violeta de Dayana.
    let unit = |c: u8| f32::from(c) / 255.0;
    assert_eq!(
        rgb_from_unit(unit(0xA7), unit(0x8B), unit(0xFA)),
        hex("#A78BFA")
    );
}

// ---------- accent_css ----------

/// Un acento de cada tipo: los de la lista de Ajustes, los de la especificación, grises de contraste
/// justo (donde el texto de `#0E0E10` no llega a 4,5:1) y un barrido de 216 colores.
fn accents() -> Vec<Rgb> {
    let mut all: Vec<Rgb> = [
        "#A78BFA", "#000080", "#FFFFFF", "#000000", "#C88800", "#3584E4", "#3A944A", "#ED5B00",
        "#D56199", "#767676", "#7A7A7A", "#6E6E6E",
    ]
    .into_iter()
    .map(hex)
    .collect();
    let steps = [0u8, 51, 102, 153, 204, 255];
    for r in steps {
        for g in steps {
            for b in steps {
                all.push(rgb(r, g, b));
            }
        }
    }
    all
}

fn strip_comments(css: &str) -> String {
    let mut out = String::new();
    let mut rest = css;
    while let Some(start) = rest.find("/*") {
        out.push_str(&rest[..start]);
        match rest[start..].find("*/") {
            Some(end) => rest = &rest[start + end + 2..],
            None => return out,
        }
    }
    out.push_str(rest);
    out
}

/// Las reglas planas de un CSS sin `@keyframes`: los selectores (sin espacios de más) y el cuerpo.
fn rules(css: &str) -> Vec<(Vec<String>, String)> {
    strip_comments(css)
        .split('}')
        .filter_map(|chunk| {
            let (selectors, body) = chunk.split_once('{')?;
            // Los bloques `@…` (p. ej. `@keyframes`) no son reglas planas.
            if selectors.trim_start().starts_with('@') {
                return None;
            }
            let selectors = selectors
                .split(',')
                .map(|s| s.split_whitespace().collect::<Vec<_>>().join(" "))
                .collect();
            Some((selectors, body.to_owned()))
        })
        .collect()
}

fn decl(body: &str, prop: &str) -> Option<String> {
    body.split(';').find_map(|d| {
        let (name, value) = d.split_once(':')?;
        (name.trim() == prop).then(|| value.trim().to_owned())
    })
}

/// El valor de `prop` en la regla cuyo selector es exactamente `selector`.
fn prop(css: &str, selector: &str, prop_name: &str) -> String {
    rules(css)
        .into_iter()
        .filter(|(sels, _)| sels.iter().any(|s| s == selector))
        .find_map(|(_, body)| decl(&body, prop_name))
        .unwrap_or_else(|| panic!("el CSS no da `{prop_name}` a `{selector}`:\n{css}"))
}

/// Un valor de color: `#RRGGBB` o `var(--x)` que apunta a `:root`.
fn color_of(css: &str, value: &str) -> Rgb {
    if let Some(name) = value.strip_prefix("var(").and_then(|v| v.strip_suffix(')')) {
        return color_of(css, &prop(css, ":root", name.trim()));
    }
    Rgb::parse_hex(value).unwrap_or_else(|| panic!("`{value}` no es #RRGGBB"))
}

fn root(css: &str, name: &str) -> Rgb {
    color_of(css, &prop(css, ":root", name))
}

const TILE: &str = ".navigation-sidebar > row:selected .dayana-tile";
const ACTIVE_DOTS: [&str; 4] = [
    ".dayana-idle .dayana-dot",
    ".dayana-listening .dayana-dot",
    ".dayana-thinking .dayana-dot",
    ".dayana-speaking .dayana-dot",
];

#[test]
fn accent_css_sets_the_accent_as_background_everywhere() {
    for accent in accents() {
        let css = accent_css(accent);
        assert_eq!(root(&css, "--accent-bg-color"), accent, "{accent:?}");
        assert_eq!(root(&css, "--dayana-user-bubble-bg"), accent, "{accent:?}");
        let tile_bg = prop(&css, TILE, "background-color");
        assert_eq!(color_of(&css, &tile_bg), accent, "{accent:?}");
    }
}

#[test]
fn accent_css_text_over_the_accent_reaches_4_5_to_1() {
    for accent in accents() {
        let css = accent_css(accent);
        let tile_fg = prop(&css, TILE, "color");
        for (what, fg) in [
            ("--accent-fg-color", root(&css, "--accent-fg-color")),
            (
                "--dayana-user-bubble-fg",
                root(&css, "--dayana-user-bubble-fg"),
            ),
            ("loseta", color_of(&css, &tile_fg)),
        ] {
            let ratio = contrast(fg, accent);
            assert!(
                ratio >= 4.5,
                "{what} {} sobre {}: {ratio:.2}:1",
                fg.to_hex(),
                accent.to_hex()
            );
        }
    }
}

#[test]
fn accent_css_accent_text_reaches_4_5_to_1_on_every_dark_background() {
    for accent in accents() {
        let css = accent_css(accent);
        let text = root(&css, "--accent-color");
        for bg in ["#17171A", "#0E0E10", "#000000"] {
            let ratio = contrast(text, hex(bg));
            assert!(
                ratio >= 4.5,
                "--accent-color {} sobre {bg}: {ratio:.2}:1 (acento {})",
                text.to_hex(),
                accent.to_hex()
            );
        }
    }
}

#[test]
fn accent_css_active_state_dots_reach_4_5_to_1_on_black() {
    for accent in accents() {
        let css = accent_css(accent);
        for selector in ACTIVE_DOTS {
            let dot = color_of(&css, &prop(&css, selector, "background-color"));
            assert!(
                contrast(dot, BLACK) >= 4.5,
                "{selector}: {} sobre negro con el acento {}",
                dot.to_hex(),
                accent.to_hex()
            );
            // Es el mismo ajuste que usa el personaje.
            assert_eq!(dot, accent_for(BLACK, accent), "{selector}");
        }
    }
}

#[test]
fn accent_css_with_the_default_violet_matches_the_backgrounds_of_style_css() {
    let css = accent_css(hex("#A78BFA"));
    for name in ["--accent-bg-color", "--dayana-user-bubble-bg"] {
        assert_eq!(root(&css, name), root(STYLE_CSS, name), "{name}");
    }
    let serie_tile = color_of(STYLE_CSS, &prop(STYLE_CSS, TILE, "background-color"));
    assert_eq!(
        color_of(&css, &prop(&css, TILE, "background-color")),
        serie_tile
    );
    for selector in ACTIVE_DOTS {
        let serie = color_of(STYLE_CSS, &prop(STYLE_CSS, selector, "background-color"));
        assert_eq!(
            color_of(&css, &prop(&css, selector, "background-color")),
            serie,
            "{selector}"
        );
    }
}

#[test]
fn accent_css_never_touches_approve_and_adds_no_animation() {
    for accent in accents() {
        let css = accent_css(accent);
        // RF-05: «Aprobar» conserva su color de serie, que ya cumple 7:1 (MB-17c).
        assert!(!css.contains("dayana-approve"), "{css}");
        // Las pruebas de `mb17a_g2` cuentan los `@keyframes` y `animation:` de style.css: aquí, ninguno.
        for banned in ["@keyframes", "animation", "@import", "url(", "expression"] {
            assert!(!css.contains(banned), "`{banned}` en el CSS:\n{css}");
        }
    }
}

#[test]
fn accent_css_has_only_rrggbb_colors() {
    for accent in accents() {
        let css = accent_css(accent);
        assert!(css.contains(&accent.to_hex()), "{css}");
        for (at, _) in css.match_indices('#') {
            let digits: String = css[at + 1..]
                .chars()
                .take_while(char::is_ascii_alphanumeric)
                .collect();
            assert!(
                digits.len() == 6 && digits.chars().all(|c| c.is_ascii_hexdigit()),
                "color que no es #RRGGBB (`#{digits}`) en:\n{css}"
            );
        }
        assert!(!css.to_lowercase().contains("rgb("), "{css}");
    }
}

// ---------- character_color ----------

#[test]
fn the_generated_css_declares_none_of_the_variables_of_the_approve_rule() {
    // RF-05: `button.dayana-approve` lee sus colores de variables de `:root`; el CSS del acento no
    // puede declararlas (si no, «Aprobar» cambiaría de color con el acento).
    // Todas las reglas que nombran el selector (la compartida con «Rechazar» y la propia).
    let bodies: Vec<String> = rules(STYLE_CSS)
        .into_iter()
        .filter(|(sels, _)| sels.iter().any(|s| s == "button.dayana-approve"))
        .map(|(_, body)| body)
        .collect();
    let body = bodies.join(";");
    let vars: Vec<&str> = body
        .split("var(--")
        .skip(1)
        .filter_map(|rest| rest.split(')').next())
        .collect();
    assert!(
        !vars.is_empty(),
        "la regla de «Aprobar» ya no usa variables: {body}"
    );
    for accent in accents() {
        let css = accent_css(accent);
        for var in &vars {
            assert!(
                !css.contains(&format!("--{var}")),
                "el CSS del acento declara --{var}, que usa «Aprobar»:\n{css}"
            );
        }
    }
}

// ---------- accent_to_apply (qué va encima de style.css) ----------

/// Las líneas de datos de una tabla de la isla; los comentarios empiezan por «# » (con espacio).
fn table(text: &str, rows: usize, name: &str) -> Vec<Vec<String>> {
    let data: Vec<Vec<String>> = text
        .lines()
        .filter(|l| !l.is_empty() && !l.starts_with("# "))
        .map(|l| l.split('\t').map(str::to_owned).collect())
        .collect();
    assert_eq!(data.len(), rows, "{name}: filas de datos");
    data
}

/// `-` es «nada»; si no, `system` o `#RRGGBB`.
fn opt_rgb(text: &str) -> Option<Rgb> {
    (text != "-").then(|| hex(text))
}

/// La misma tabla que lee `accentToApply` de la isla (`tests/accent.test.js`).
#[test]
fn accent_to_apply_matches_the_table_shared_with_the_island() {
    let rows = table(
        include_str!("../../../extension/dayana@andresdvst.github.io/tests/accent_apply_cases.tsv"),
        12,
        "accent_apply_cases.tsv",
    );
    for row in rows {
        let [accent, high_contrast, system, want] = &row[..] else {
            panic!("se esperaban 4 columnas: {row:?}");
        };
        let accent = match accent.as_str() {
            "-" => None,
            "system" => Some(Accent::System),
            color => Some(Accent::Color(hex(color))),
        };
        assert_eq!(
            accent_to_apply(accent, high_contrast == "0", opt_rgb(system)),
            opt_rgb(want),
            "{row:?}"
        );
    }
}

/// La paleta que la isla copia en `GNOME_ACCENTS` es la de libadwaita que usa la ventana.
#[test]
#[ignore = "necesita pantalla: adw::init (G3 de Linux con --include-ignored)"]
fn gnome_accents_table_matches_libadwaita() {
    adw::init().expect("adw::init necesita una pantalla (DISPLAY o WAYLAND_DISPLAY)");
    let rows = table(
        include_str!("../../../extension/dayana@andresdvst.github.io/tests/gnome_accents.tsv"),
        9,
        "gnome_accents.tsv",
    );
    for row in rows {
        let [name, want] = &row[..] else {
            panic!("se esperaban 2 columnas: {row:?}");
        };
        let color = match name.as_str() {
            "blue" => adw::AccentColor::Blue,
            "teal" => adw::AccentColor::Teal,
            "green" => adw::AccentColor::Green,
            "yellow" => adw::AccentColor::Yellow,
            "orange" => adw::AccentColor::Orange,
            "red" => adw::AccentColor::Red,
            "pink" => adw::AccentColor::Pink,
            "purple" => adw::AccentColor::Purple,
            "slate" => adw::AccentColor::Slate,
            other => panic!("nombre de accent-color desconocido: {other}"),
        };
        let rgba = color.to_rgba();
        assert_eq!(
            rgb_from_unit(rgba.red(), rgba.green(), rgba.blue()),
            hex(want),
            "{name}"
        );
    }
}

#[test]
fn character_color_follows_the_accent_in_the_active_states_only() {
    for accent in accents() {
        for state in ["idle", "listening", "thinking", "speaking"] {
            let color = character_color(Some(state), accent);
            let got = Rgb::parse_hex(&color).unwrap_or_else(|| panic!("{state}: {color}"));
            assert!(
                contrast(got, BLACK) >= 4.5,
                "{state}: {color} con {accent:?}"
            );
            assert_eq!(got, accent_for(BLACK, accent), "{state}");
        }
        for state in [
            Some("approval"),
            Some("deaf"),
            Some("muted"),
            Some("paused_locked"),
            Some("voice_off"),
            Some("bogus"),
            None,
        ] {
            assert_eq!(
                character_color(state, accent),
                state_color(state),
                "{state:?}"
            );
        }
    }
    // Un acento que ya contrasta no se toca; uno oscuro se aclara.
    assert_eq!(character_color(Some("idle"), hex("#A78BFA")), "#A78BFA");
    assert_ne!(character_color(Some("idle"), hex("#000080")), "#000080");
}

#[test]
fn character_color_is_always_accepted_by_tint_svg() {
    let svg = r#"<svg><path fill="currentColor"/></svg>"#;
    for accent in accents() {
        let color = character_color(Some("speaking"), accent);
        assert!(tint_svg(svg, &color).is_ok(), "{color}");
    }
}

// ---------- tint_svg admite cualquier #RRGGBB ----------

#[test]
fn tint_svg_accepts_any_rrggbb_and_rejects_the_rest() {
    let svg = r#"<svg><path fill="currentColor"/><g stroke="currentColor"/></svg>"#;
    for ok in ["#123456", "#000000", "#FFFFFF", "#A78BFA", "#3584E4"] {
        let out = tint_svg(svg, ok).expect("#RRGGBB válido");
        assert!(!out.contains("currentColor"), "{out}");
        assert_eq!(out.matches(ok).count(), 2, "{out}");
    }
    for bad in [
        "",
        "red",
        "#FFF",
        "#12345G",
        "#12345",
        "#1234567",
        "123456",
        "url(#x)",
        "currentColor",
        " #123456",
        "#123456 ",
        "#123456\n",
        "#A78BFA\"/><script",
        "#123456\"/><script>alert(1)</script><path fill=\"",
    ] {
        assert!(tint_svg(svg, bad).is_err(), "{bad:?} debía rechazarse");
    }
}

// ---------- el selector de Ajustes ----------

fn snap(accent: Accent) -> SettingsSnapshot {
    SettingsSnapshot {
        accent,
        ..SettingsSnapshot::default()
    }
}

#[test]
fn selector_options_are_system_plus_five_fixed_colors_in_order() {
    let want = [
        (Accent::System, "Del sistema"),
        (Accent::Color(hex("#A78BFA")), "Violeta"),
        (Accent::Color(hex("#3584E4")), "Azul"),
        (Accent::Color(hex("#3A944A")), "Verde"),
        (Accent::Color(hex("#ED5B00")), "Naranja"),
        (Accent::Color(hex("#D56199")), "Rosa"),
    ];
    assert_eq!(ACCENTS, want);
}

#[test]
fn selector_index_and_at_are_inverse_and_reject_the_unlisted() {
    for (i, (accent, _)) in ACCENTS.iter().enumerate() {
        let i = u32::try_from(i).expect("cabe");
        assert_eq!(accent_index(*accent), Some(i));
        assert_eq!(accent_at(i), Some(*accent));
    }
    // Un color válido del archivo que la lista no tiene: sin índice.
    assert_eq!(accent_index(Accent::Color(hex("#112233"))), None);
    // Fuera de la lista (también `GTK_INVALID_LIST_POSITION`).
    assert_eq!(accent_at(6), None);
    assert_eq!(accent_at(u32::MAX), None);
    // El de la plataforma siempre está en la lista.
    assert!(accent_index(Accent::default()).is_some());
}

#[test]
fn accent_to_save_is_none_unless_the_selector_changed() {
    let violet = Accent::Color(hex("#A78BFA"));
    let blue = Accent::Color(hex("#3584E4"));
    for same in [Accent::System, violet, blue] {
        assert_eq!(accent_to_save(&snap(same), &snap(same)), None, "{same:?}");
    }
    // Un `#112233` del archivo que el selector no puede mostrar: sin tocarlo no se pisa.
    let unlisted = Accent::Color(hex("#112233"));
    assert_eq!(accent_to_save(&snap(unlisted), &snap(unlisted)), None);
    // Cambió: se guarda lo nuevo, también volver a «Del sistema» o al violeta.
    assert_eq!(accent_to_save(&snap(violet), &snap(blue)), Some(blue));
    assert_eq!(
        accent_to_save(&snap(blue), &snap(Accent::System)),
        Some(Accent::System)
    );
    assert_eq!(
        accent_to_save(&snap(Accent::System), &snap(violet)),
        Some(violet)
    );
    assert_eq!(accent_to_save(&snap(unlisted), &snap(blue)), Some(blue));
}

#[test]
fn accent_choice_keeps_the_loaded_one_without_a_valid_row() {
    let unlisted = Accent::Color(hex("#112233"));
    // Sin elección (`GTK_INVALID_LIST_POSITION` o fuera de la lista): el cargado, aunque no esté en la lista.
    assert_eq!(accent_choice(u32::MAX, unlisted), unlisted);
    assert_eq!(accent_choice(6, Accent::System), Accent::System);
    // Con elección, manda la fila.
    for (i, (accent, _)) in ACCENTS.iter().enumerate() {
        let row = u32::try_from(i).expect("cabe");
        assert_eq!(accent_choice(row, unlisted), *accent);
    }
}

#[test]
fn changing_the_accent_counts_as_unsaved() {
    let loaded = snap(Accent::Color(hex("#A78BFA")));
    assert!(!loaded.has_unsaved(&loaded.clone(), false));
    for (other, _) in ACCENTS {
        if other == loaded.accent {
            continue;
        }
        assert!(loaded.has_unsaved(&snap(other), false), "{other:?}");
    }
}
