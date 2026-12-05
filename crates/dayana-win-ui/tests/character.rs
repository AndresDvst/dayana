//! W-10a tanda B2 (#43, RF-06.4, RF-06.8, ADR-46): pruebas del modelo puro del personaje, contra los
//! valores de `character.js` y `model.js` de la isla de GNOME.

use dayana_win_ui::character::{
    FRAME_REST, Frame, Layer, Timers, blink_delay_ms, blink_random, blink_scale, frame, is_moving,
    layers, needs_frames, pivot, restarts, rotated_svg, sprite, timers,
};

const EPS: f32 = 1e-4;

fn approx(got: f32, want: f32, what: &str) {
    assert!(
        (got - want).abs() < EPS,
        "{what}: esperado {want}, obtenido {got}"
    );
}

fn frame_is_rest(f: Frame, what: &str) {
    approx(f.dx, 0.0, &format!("{what} dx"));
    approx(f.dy, 0.0, &format!("{what} dy"));
    approx(f.sx, 1.0, &format!("{what} sx"));
    approx(f.sy, 1.0, &format!("{what} sy"));
    approx(f.opacity, 1.0, &format!("{what} opacity"));
    approx(f.angle, 0.0, &format!("{what} angle"));
}

#[test]
fn estados_quietos_no_se_mueven() {
    for state in [None, Some("idle"), Some("voice_off"), Some("inventado")] {
        for layer in ["root", "arcL", "eyeL", "z", "badge"] {
            let f = frame(state, layer, 0);
            frame_is_rest(f, &format!("{state:?}/{layer} en 0"));
            frame_is_rest(
                frame(state, layer, 5_000),
                &format!("{state:?}/{layer} tarde"),
            );
        }
        assert!(!is_moving(state, 0), "{state:?} no se mueve en 0");
        assert!(!is_moving(state, 100), "{state:?} no se mueve");
    }
}

#[test]
fn reposo_constante() {
    let f = FRAME_REST;
    frame_is_rest(f, "FRAME_REST");
}

#[test]
fn listening_arcos_laten() {
    // Pulse half 700, escala 1,12, opacidad desde 102/255.
    let from = 102.0 / 255.0;
    let f = frame(Some("listening"), "arcL", 0);
    approx(f.opacity, from, "inicio opacidad");
    approx(f.sx, 1.0, "inicio escala");
    // Mitad del tramo de ida (350 ms): IO(0,5) = 0,5.
    let f = frame(Some("listening"), "arcL", 350);
    approx(f.opacity, from + (1.0 - from) * 0.5, "mitad opacidad");
    approx(f.sx, 1.0 + 0.12 * 0.5, "mitad escala");
    // Ida completa (700 ms): extremo.
    let f = frame(Some("listening"), "arcL", 700);
    approx(f.opacity, 1.0, "fin de ida opacidad");
    approx(f.sx, 1.12, "fin de ida escala");
    // Vuelta completa (1400 ms): otra vez el inicio del ciclo.
    let f = frame(Some("listening"), "arcL", 1400);
    approx(f.opacity, from, "repite opacidad");
    approx(f.sx, 1.0, "repite escala");
    assert!(is_moving(Some("listening"), 99_000), "siempre se mueve");
    // Otra capa de la misma postura no se mueve.
    frame_is_rest(frame(Some("listening"), "eyeL", 350), "listening eyeL");
}

#[test]
fn thinking_puntos_saltan_con_retardo() {
    // Bounce: opacidad desde 89/255, sube 0,25 del lado en 450 ms.
    let from = 89.0 / 255.0;
    let f = frame(Some("thinking"), "dot1", 0);
    approx(f.opacity, from, "dot1 inicio");
    approx(f.dy, 0.0, "dot1 inicio dy");
    let f = frame(Some("thinking"), "dot1", 450);
    approx(f.opacity, 1.0, "dot1 ida opacidad");
    approx(f.dy, -0.25, "dot1 ida dy");
    let f = frame(Some("thinking"), "dot1", 900);
    approx(f.opacity, from, "dot1 repite");
    // dot2 arranca 150 ms después: en 149 sigue quieto, en 150 empieza.
    approx(
        frame(Some("thinking"), "dot2", 149).opacity,
        from,
        "dot2 antes del retardo",
    );
    approx(frame(Some("thinking"), "dot2", 150).dy, 0.0, "dot2 empieza");
    approx(
        frame(Some("thinking"), "dot2", 600).dy,
        -0.25,
        "dot2 ida (150+450)",
    );
    assert!(is_moving(Some("thinking"), 42_000), "siempre se mueve");
}

#[test]
fn speaking_arcos_con_periodos_distintos() {
    // arcL: delay 0, half 430, escala 1,3, desde 120/255.
    let from = 120.0 / 255.0;
    let f = frame(Some("speaking"), "arcL", 0);
    approx(f.opacity, from, "arcL inicio");
    approx(f.sx, 1.0, "arcL inicio escala");
    approx(frame(Some("speaking"), "arcL", 430).sx, 1.3, "arcL ida");
    // arcR: delay 350, half 610.
    let f = frame(Some("speaking"), "arcR", 349);
    approx(f.opacity, from, "arcR antes del retardo");
    approx(f.sx, 1.0, "arcR antes del retardo escala");
    approx(
        frame(Some("speaking"), "arcR", 350 + 610).sx,
        1.3,
        "arcR ida (350+610)",
    );
    assert!(is_moving(Some("speaking"), 7_777), "siempre se mueve");
}

#[test]
fn approval_salta_y_latea_luego_reposa() {
    // root: jump 0 -> -0,1 (180, OUT) -> 0 (180, IO).
    let f = frame(Some("approval"), "root", 0);
    approx(f.dy, 0.0, "jump inicio");
    approx(frame(Some("approval"), "root", 180).dy, -0.1, "jump cumbre");
    approx(
        frame(Some("approval"), "root", 270).dy,
        -0.1 + 0.1 * 0.5,
        "jump bajada mitad",
    );
    // A los 360 ms el golpe acaba en reposo.
    frame_is_rest(frame(Some("approval"), "root", 360), "jump fin");
    frame_is_rest(frame(Some("approval"), "root", 5_000), "jump tarde");
    // badge: beat con retardo 360; lateo 1 -> 1,18.
    frame_is_rest(
        frame(Some("approval"), "badge", 359),
        "beat antes del retardo",
    );
    approx(
        frame(Some("approval"), "badge", 360).sx,
        1.0,
        "beat empieza",
    );
    approx(
        frame(Some("approval"), "badge", 360 + 300).sx,
        1.18,
        "beat primer pico",
    );
    // A 360 + 6*300 = 2160 acaba en reposo.
    frame_is_rest(frame(Some("approval"), "badge", 2160), "beat fin");
    assert!(is_moving(Some("approval"), 2159), "latea hasta el final");
    assert!(!is_moving(Some("approval"), 2160), "después, quieto");
}

#[test]
fn muted_cierra_ojos_y_hace_pop() {
    // eyeL: close 1 -> 0,1 en 200 ms.
    approx(frame(Some("muted"), "eyeL", 0).sy, 1.0, "close inicio");
    approx(
        frame(Some("muted"), "eyeL", 200).sy,
        1.0,
        "close fin (caparazon cerrada)",
    );
    approx(
        frame(Some("muted"), "eyeL", 100).sy,
        1.0 + (0.1 - 1.0) * 0.5,
        "close mitad",
    );
    // badge: pop con retardo 360, escala 0 -> 1.
    approx(
        frame(Some("muted"), "badge", 100).sx,
        0.0,
        "pop antes del retardo",
    );
    approx(
        frame(Some("muted"), "badge", 360).sx,
        0.0,
        "pop justo al empezar",
    );
    approx(frame(Some("muted"), "badge", 720).sx, 1.0, "pop fin");
    assert!(is_moving(Some("muted"), 719), "el pop dura hasta 720");
    assert!(!is_moving(Some("muted"), 720), "después, quieto");
}

#[test]
fn paused_locked_la_z_flota() {
    let f = frame(Some("paused_locked"), "z", 0);
    approx(f.opacity, 0.0, "float inicio");
    approx(f.dx, 0.0, "float inicio dx");
    approx(f.dy, 0.0, "float inicio dy");
    // Fin del primer tramo (540 ms).
    let f = frame(Some("paused_locked"), "z", 540);
    approx(f.opacity, 1.0, "float tramo 1 opacidad");
    approx(f.dx, 0.02, "float tramo 1 dx");
    approx(f.dy, -0.05, "float tramo 1 dy");
    // Fin total (1800 ms): se apaga y se queda apagada arriba, como en `character.js`.
    approx(
        frame(Some("paused_locked"), "z", 1799).opacity,
        0.0,
        "float casi al final",
    );
    for t in [1800, 60_000] {
        let f = frame(Some("paused_locked"), "z", t);
        approx(f.opacity, 0.0, "float fin opacidad");
        approx(f.dx, 0.045, "float fin dx");
        approx(f.dy, -0.14, "float fin dy");
    }
    // Sin animaciones la «z» sigue visible.
    let still = sprite(Some("paused_locked"), "z", 60_000, None, false, 18.0);
    approx(still.opacity, 1.0, "z sin animaciones");
    assert!(is_moving(Some("paused_locked"), 1799), "flota hasta 1800");
    assert!(!is_moving(Some("paused_locked"), 1800), "después, quieto");
}

#[test]
fn deaf_se_contonea_y_para() {
    approx(frame(Some("deaf"), "root", 0).angle, 0.0, "sway inicio");
    approx(
        frame(Some("deaf"), "root", 240).angle,
        8.0,
        "sway primer tramo",
    );
    approx(
        frame(Some("deaf"), "root", 480).angle,
        -8.0,
        "sway segundo tramo",
    );
    approx(
        frame(Some("deaf"), "root", 600).angle,
        -8.0 + 16.0 * 0.5,
        "sway tercer tramo mitad",
    );
    // Fin (5 tramos de 240 = 1200 ms): reposo.
    frame_is_rest(frame(Some("deaf"), "root", 1200), "sway fin");
    assert!(is_moving(Some("deaf"), 1199), "se contonea hasta 1200");
    assert!(!is_moving(Some("deaf"), 1200), "después, quieto");
}

#[test]
fn blink_scale_va_y_vuelve() {
    approx(blink_scale(0), 1.0, "parpadeo inicio");
    approx(blink_scale(90), 0.1, "parpadeo cerrado");
    approx(blink_scale(180), 1.0, "parpadeo reabierto");
    approx(blink_scale(1_000), 1.0, "parpadeo fuera");
    approx(blink_scale(45), 1.0 - 0.9 * 0.5, "parpadeo cerrando");
    approx(blink_scale(135), 0.1 + 0.9 * 0.5, "parpadeo abriendo");
}

#[test]
fn blink_delay_limites() {
    assert_eq!(blink_delay_ms(0), 12_000);
    assert_eq!(blink_delay_ms(u32::MAX), 20_000);
    for r in [0, 1, 1_000, u32::MAX / 2, u32::MAX - 1, u32::MAX] {
        let d = blink_delay_ms(r);
        assert!((12_000..=20_000).contains(&d), "{r} -> {d}");
    }
}

#[test]
fn pivot_de_las_capas() {
    assert_eq!(pivot("arcL"), (0.08, 0.52));
    assert_eq!(pivot("arcR"), (0.92, 0.52));
    assert_eq!(pivot("eyeL"), (0.37, 0.5));
    assert_eq!(pivot("eyeR"), (0.63, 0.5));
    assert_eq!(pivot("mouth"), (0.5, 0.64));
    assert_eq!(pivot("badge"), (0.82, 0.2));
    assert_eq!(pivot("sparks"), (0.535, 0.2));
    assert_eq!(pivot("root"), (0.5, 0.5));
    assert_eq!(pivot("z"), (0.5, 0.5));
    assert_eq!(pivot("inventada"), (0.5, 0.5));
}

/// Las claves y el orden de cada estado son los de `CHARACTER_LAYERS`/`POSES` de `model.js`. `root`
/// no es una capa: nunca sale.
#[test]
fn layers_keys_and_order_per_state() {
    let cases: &[(Option<&str>, &[&str])] = &[
        (Some("idle"), &["body", "eyeL", "eyeR"]),
        (Some("listening"), &["arcL", "arcR", "body", "eyeL", "eyeR"]),
        (
            Some("thinking"),
            &["body", "eyeL", "eyeR", "dot1", "dot2", "dot3"],
        ),
        (Some("speaking"), &["arcL", "arcR", "body", "eyeL", "eyeR"]),
        (Some("approval"), &["body", "eyeL", "eyeR", "badge"]),
        (Some("muted"), &["body", "eyeL", "eyeR", "badge"]),
        (
            Some("paused_locked"),
            &["body", "eyeL", "eyeR", "badge", "z"],
        ),
        (Some("deaf"), &["body", "eyeL", "eyeR", "badge"]),
        (Some("voice_off"), &["body", "eyeL", "eyeR"]),
        (None, &["body", "eyeL", "eyeR"]),
    ];
    for (state, want) in cases {
        let got: Vec<&str> = layers(*state).iter().map(|l| l.key).collect();
        assert_eq!(got, *want, "{state:?}");
        assert!(!got.contains(&"root"), "{state:?}: root no es capa");
    }
}

/// Cada capa lleva su SVG no vacío y `tinted` según si el fichero es `*-symbolic.svg`.
#[test]
fn layers_carry_a_svg_and_the_tint_flag() {
    for (state, tinted_keys) in [
        (Some("idle"), &[][..]),
        (Some("listening"), &["arcL", "arcR"][..]),
        (Some("thinking"), &["dot1", "dot2", "dot3"][..]),
        (Some("approval"), &["badge"][..]),
        (Some("paused_locked"), &["badge", "z"][..]),
    ] {
        for layer in layers(state) {
            assert!(!layer.svg.is_empty(), "{state:?}/{} sin svg", layer.key);
            assert_eq!(
                layer.tinted,
                tinted_keys.contains(&layer.key),
                "{state:?}/{} tinted",
                layer.key
            );
        }
    }
}

/// Un estado que esta versión no conoce no pinta el estado: sale la postura desconectada, como `None`.
#[test]
fn an_unknown_state_gives_the_disconnected_layers() {
    for state in [None, Some(""), Some("levitating")] {
        let got: Vec<&str> = layers(state).iter().map(|l| l.key).collect();
        assert_eq!(got, ["body", "eyeL", "eyeR"], "{state:?}");
        assert!(
            layers(state).iter().all(|l| !l.tinted),
            "{state:?}: la postura desconectada no se tiñe"
        );
    }
}

/// `Layer` es copiable y comparable: la isla puede pasarla por valor sin clonar el SVG.
#[test]
fn a_layer_is_copy_and_eq() {
    let l: Layer = layers(Some("idle"))[0];
    let copy = l;
    assert_eq!(l, copy);
    assert_eq!(l.key, "body");
    assert!(!l.tinted);
}

// ---- `sprite`: la capa colocada en la caja de la isla ----

/// Sin animaciones la postura no se mueve: la capa ocupa toda la caja, opaca y sin giro.
#[test]
fn a_still_sprite_fills_the_box() {
    for key in ["root", "body", "arcL", "eyeL"] {
        let s = sprite(Some("thinking"), key, 300, Some(90), false, 18.0);
        assert_eq!(s.x, 0.0, "{key} x");
        assert_eq!(s.y, 0.0, "{key} y");
        assert_eq!(s.w, 18.0, "{key} w");
        assert_eq!(s.h, 18.0, "{key} h");
        assert_eq!(s.opacity, 1.0, "{key} opacity");
        assert_eq!(s.angle, 0.0, "{key} angle");
    }
}

/// En reposo (`idle`) la capa ocupa toda la caja: sin desplazamiento ni escala, el pivote da el
/// mismo borde (0,0) y tamaño `side`.
#[test]
fn an_idle_layer_sits_on_the_whole_box() {
    let s = sprite(Some("idle"), "eyeL", 0, None, true, 18.0);
    approx(s.x, 0.0, "x");
    approx(s.y, 0.0, "y");
    approx(s.w, 18.0, "w");
    approx(s.h, 18.0, "h");
    approx(s.opacity, 1.0, "opacity");
    approx(s.angle, 0.0, "angle");
}

/// La escala va alrededor del pivote de la capa: al crecer, el pivote no se mueve y la capa crece
/// hacia los dos lados. `arcL` tiene pivote en (0,08, 0,52).
#[test]
fn the_scale_grows_around_the_layer_pivot() {
    // Escucha, arco izquierdo a media ida (350 ms): escala 1,06 (1 + 0,12·0,5).
    let s = sprite(Some("listening"), "arcL", 350, None, true, 100.0);
    let scale = 1.0 + 0.12 * 0.5;
    approx(s.w, 100.0 * scale, "ancho");
    approx(s.h, 100.0 * scale, "alto");
    approx(s.x, 0.08 * 100.0 * (1.0 - scale), "x");
    approx(s.y, 0.52 * 100.0 * (1.0 - scale), "y");
}

/// El desplazamiento de `root` mueve la capa; el de la capa se suma al de `root`.
#[test]
fn root_and_layer_shifts_add_up() {
    // `deaf` gira `root` (sway) pero no traslada; usa un estado que traslada `root`: `approval`
    // salta (root dy) a los 180 ms.
    let s = sprite(Some("approval"), "body", 180, None, true, 100.0);
    // jump: dy = -0,1 en el pivote de `body` (0,5, 0,5); sin escala, x/y son solo el desplazamiento.
    approx(s.x, 0.0, "x");
    approx(s.y, -0.1 * 100.0, "y con el salto de root");
    approx(s.w, 100.0, "w");
    approx(s.h, 100.0, "h");
}

/// El parpadeo solo cierra los ojos: encoge su escala vertical, no la horizontal ni otras capas.
#[test]
fn the_blink_only_squashes_the_eyes_vertically() {
    let open = sprite(Some("idle"), "eyeL", 0, None, true, 100.0);
    let closed = sprite(Some("idle"), "eyeL", 0, Some(90), true, 100.0);
    approx(open.h, 100.0, "ojo abierto alto");
    approx(closed.h, 10.0, "ojo cerrado alto (0,1)");
    approx(closed.w, 100.0, "el ancho no cambia");
    // El pivote de eyeL es (0,37, 0,5): al encoger por el pivote, la `y` se mueve y la `x` no.
    approx(closed.y, 0.5 * 100.0 * (1.0 - 0.1), "y del ojo cerrado");
    approx(closed.x, 0.0, "x del ojo cerrado");
}

/// El parpadeo no toca a otras capas: el cuerpo no se encoge aunque haya `blink_t`.
#[test]
fn the_blink_leaves_other_layers_alone() {
    let s = sprite(Some("idle"), "body", 0, Some(90), true, 100.0);
    approx(s.h, 100.0, "el cuerpo no parpadea");
}

/// El giro de la capa sale del fotograma: `deaf` contonea `root` (±8°).
#[test]
fn the_angle_comes_from_the_frame() {
    let s = sprite(Some("deaf"), "body", 240, None, true, 100.0);
    approx(s.angle, 8.0, "giro de sway");
}

/// La opacidad del pulso baja la del sprite (`listening` arranca en 102/255).
#[test]
fn the_opacity_comes_from_the_layer_frame() {
    let s = sprite(Some("listening"), "arcL", 0, None, true, 100.0);
    approx(s.opacity, 102.0 / 255.0, "opacidad inicial del arco");
}

/// Los fotogramas solo siguen mientras hay movimiento o un parpadeo a medias (CC-01).
#[test]
fn frames_are_only_needed_while_something_moves() {
    assert!(needs_frames(Some("listening"), 60_000, None));
    assert!(needs_frames(Some("deaf"), 1199, None));
    assert!(!needs_frames(Some("deaf"), 1200, None));
    assert!(!needs_frames(Some("idle"), 0, None));
    assert!(needs_frames(Some("idle"), 15_000, Some(179)));
    assert!(!needs_frames(Some("idle"), 15_000, Some(180)));
}

/// La hora del sistema (menos de 10^9 ns) llega a todo el intervalo del parpadeo.
#[test]
fn the_clock_nanos_cover_the_whole_blink_interval() {
    let delays: Vec<u32> = (0..1000)
        .map(|i| blink_delay_ms(blink_random(i * 999_900)))
        .collect();
    assert!(delays.iter().any(|d| *d < 13_000));
    assert!(delays.iter().any(|d| *d > 19_000));
}

/// Todas las capas usan el lienzo de 100×100 y se pueden envolver en el giro.
#[test]
fn every_layer_can_be_rotated_around_the_canvas_center() {
    let states = [
        None,
        Some("idle"),
        Some("listening"),
        Some("thinking"),
        Some("speaking"),
        Some("approval"),
        Some("muted"),
        Some("paused_locked"),
        Some("deaf"),
        Some("voice_off"),
    ];
    for layer in states.into_iter().flat_map(layers) {
        assert!(layer.svg.contains("viewBox=\"0 0 100 100\""), "{layer:?}");
        let turned = rotated_svg(layer.svg, -8.0).expect("capa girada");
        let (head, tail) = turned
            .split_once("<g transform=\"rotate(-8 50 50)\">")
            .expect("grupo del giro");
        assert!(
            head.trim_end().ends_with('>') && head.contains("<svg"),
            "{turned}"
        );
        assert!(tail.trim_end().ends_with("</g></svg>"), "{turned}");
        assert_eq!(
            turned.matches("<path").count(),
            layer.svg.matches("<path").count()
        );
    }
    assert_eq!(rotated_svg("no es un svg", 8.0), None);
}

// ---- Cuándo se arman los temporizadores de la isla (CC-01) ----

const EVERY_STATE: [Option<&str>; 11] = [
    None,
    Some("idle"),
    Some("listening"),
    Some("thinking"),
    Some("speaking"),
    Some("approval"),
    Some("muted"),
    Some("paused_locked"),
    Some("deaf"),
    Some("voice_off"),
    Some("levitating"),
];

#[test]
fn without_animations_there_are_no_frames_and_no_blink() {
    for state in EVERY_STATE {
        for t in [0, 100, 60_000] {
            for blink_t in [None, Some(0), Some(90)] {
                assert_eq!(
                    timers(state, false, t, blink_t),
                    Timers {
                        frames: false,
                        blink: false
                    },
                    "{state:?} t={t} blink={blink_t:?}"
                );
            }
        }
    }
}

#[test]
fn the_blink_is_only_scheduled_in_idle() {
    for state in EVERY_STATE {
        for t in [0, 60_000] {
            assert_eq!(
                timers(state, true, t, None).blink,
                state == Some("idle"),
                "{state:?} t={t}"
            );
        }
    }
}

#[test]
fn frames_stop_when_each_hit_ends_and_go_on_in_the_loops() {
    for (state, end) in [
        ("approval", 2160),
        ("muted", 720),
        ("paused_locked", 1800),
        ("deaf", 1200),
    ] {
        assert!(timers(Some(state), true, 0, None).frames, "{state} empieza");
        assert!(
            timers(Some(state), true, end - 1, None).frames,
            "{state} antes del final"
        );
        assert!(
            !timers(Some(state), true, end, None).frames,
            "{state} al acabar"
        );
    }
    for state in ["listening", "thinking", "speaking"] {
        assert!(timers(Some(state), true, u32::MAX, None).frames, "{state}");
    }
    for state in [None, Some("idle"), Some("voice_off"), Some("levitating")] {
        assert!(!timers(state, true, 0, None).frames, "{state:?} quieto");
    }
    // El parpadeo en reposo pide fotogramas solo mientras dura.
    assert!(timers(Some("idle"), true, 15_000, Some(179)).frames);
    assert!(!timers(Some("idle"), true, 15_000, Some(180)).frames);
}

#[test]
fn repeating_the_same_state_does_not_restart() {
    for state in EVERY_STATE {
        for animate in [false, true] {
            assert!(
                !restarts((state, animate), (state, animate)),
                "{state:?} {animate}"
            );
            assert!(
                restarts((state, animate), (state, !animate)),
                "{state:?}: cambian las animaciones"
            );
        }
    }
    assert!(restarts((Some("idle"), true), (Some("muted"), true)));
    assert!(restarts((None, true), (Some("idle"), true)));
    assert!(restarts((Some("idle"), true), (None, true)));
}
