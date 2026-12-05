//! W-10a tanda B2 (#43, RF-06.4, RF-06.8, ADR-46): el modelo PURO de las animaciones del personaje
//! para la isla de Windows, sin Slint ni nada de Windows. Copia las duraciones, retardos y amplitudes
//! de `character.js` y `model.js` de la isla de GNOME. `t_ms` cuenta desde que se entró en el estado.

use dayana_common::character::layer_svg;
use dayana_common::ui_text::character_layers;

/// Una capa del personaje para pintarla: su clave lógica (la que entiende [`frame`]), el SVG y si es
/// recoloreable (`*-symbolic.svg`: solo esas las tinta `St`). `root` no es una capa: [`frame`] con
/// `"root"` afecta a todas, así que no sale de [`layers`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Layer {
    pub key: &'static str,
    pub svg: &'static str,
    pub tinted: bool,
}

/// La clave lógica de una capa a partir del nombre de su fichero (`CHARACTER_LAYERS` de `model.js`).
fn layer_key(file: &str) -> Option<&'static str> {
    match file {
        "arc-left-symbolic.svg" => Some("arcL"),
        "arc-right-symbolic.svg" => Some("arcR"),
        f if f.starts_with("eye-l-") => Some("eyeL"),
        f if f.starts_with("eye-r-") => Some("eyeR"),
        "dot-1-symbolic.svg" => Some("dot1"),
        "dot-2-symbolic.svg" => Some("dot2"),
        "dot-3-symbolic.svg" => Some("dot3"),
        f if f.starts_with("badge-") => Some("badge"),
        "z-symbolic.svg" => Some("z"),
        f if f.starts_with("body") => Some("body"),
        _ => None,
    }
}

/// Un fotograma del personaje para una capa y un instante.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Frame {
    /// Desplazamiento horizontal, en fracción del lado.
    pub dx: f32,
    /// Desplazamiento vertical, en fracción del lado.
    pub dy: f32,
    /// Escala horizontal.
    pub sx: f32,
    /// Escala vertical.
    pub sy: f32,
    /// Opacidad, de 0 a 1.
    pub opacity: f32,
    /// Giro en grados.
    pub angle: f32,
}

/// El reposo: sin desplazamiento ni giro, escala 1 y opacidad 1.
pub const FRAME_REST: Frame = Frame {
    dx: 0.0,
    dy: 0.0,
    sx: 1.0,
    sy: 1.0,
    opacity: 1.0,
    angle: 0.0,
};

/// Las capas de [`character_layers`] del estado `state` en su orden, con su clave lógica, su SVG y si
/// se recolorea. `root` no está: [`frame`] con `"root"` se aplica a todas.
pub fn layers(state: Option<&str>) -> Vec<Layer> {
    character_layers(state)
        .into_iter()
        .filter_map(|file| {
            let key = layer_key(file)?;
            let svg = layer_svg(file)?;
            Some(Layer {
                key,
                svg,
                tinted: file.ends_with("-symbolic.svg"),
            })
        })
        .collect()
}

/// `EASE_IN_OUT_SINE` de Clutter (`IO` en `character.js`).
fn ease_io(p: f64) -> f64 {
    0.5 * (1.0 - (std::f64::consts::PI * p).cos())
}

/// `EASE_OUT_QUAD` de Clutter (`OUT` en `character.js`).
fn ease_out_quad(p: f64) -> f64 {
    1.0 - (1.0 - p) * (1.0 - p)
}

/// `EASE_OUT_BACK` de Clutter, el del golpe `pop`.
fn ease_out_back(p: f64) -> f64 {
    const C1: f64 = 1.701_58;
    const C3: f64 = C1 + 1.0;
    let u = p - 1.0;
    1.0 + C3 * u * u * u + C1 * u * u
}

/// Cómo va la animación en el instante `t` (menos el retardo `delay`, en ms) dentro de un ciclo de
/// ida y vuelta de `half` ms: 0 en el extremo inicial, 1 en el medio, 0 al volver; antes del retardo,
/// 0. La usan los bucles `pulse` y `bounce` (autoReverse infinito con `EASE_IN_OUT_SINE`).
fn ping_pong(t: f64, delay: f64, half: f64) -> f64 {
    let h = t - delay;
    if h < 0.0 {
        return 0.0;
    }
    let cycle = 2.0 * half;
    let u = h % cycle;
    if u < half {
        ease_io(u / half)
    } else {
        ease_io((cycle - u) / half)
    }
}

/// Empaqueta un fotograma calculado en `f64` a los `f32` de [`Frame`].
fn frame_f64(dx: f64, dy: f64, sx: f64, sy: f64, opacity: f64, angle: f64) -> Frame {
    Frame {
        dx: dx as f32,
        dy: dy as f32,
        sx: sx as f32,
        sy: sy as f32,
        opacity: opacity as f32,
        angle: angle as f32,
    }
}

/// `frame` de la capa `layer` en el estado `state`, `t_ms` ms después de entrar en él. Los estados
/// que no tienen animación (o no la tienen para esa capa) devuelven el reposo.
pub fn frame(state: Option<&str>, layer: &str, t_ms: u32) -> Frame {
    let t = f64::from(t_ms);
    match state {
        // Bucles: solo las capas de la postura con bucle se mueven.
        Some("listening") => match layer {
            "arcL" | "arcR" => pulse(t, 0.0, 700.0, 1.12, 102.0 / 255.0),
            _ => FRAME_REST,
        },
        Some("thinking") => match layer {
            "dot1" => bounce(t, 0.0, 0.25),
            "dot2" => bounce(t, 150.0, 0.25),
            "dot3" => bounce(t, 300.0, 0.25),
            _ => FRAME_REST,
        },
        Some("speaking") => match layer {
            "arcL" => pulse(t, 0.0, 430.0, 1.3, 120.0 / 255.0),
            "arcR" => pulse(t, 350.0, 610.0, 1.3, 120.0 / 255.0),
            _ => FRAME_REST,
        },
        // Golpes únicos: cada capa acaba en reposo al terminar su tramo, salvo la «z», que queda apagada.
        Some("approval") => match layer {
            "root" if t < 360.0 => jump(t),
            "badge" => beat(t, 360.0),
            _ => FRAME_REST,
        },
        Some("muted") => match layer {
            "eyeL" | "eyeR" => close(t, 0.0),
            "badge" => pop(t, 360.0),
            _ => FRAME_REST,
        },
        Some("paused_locked") => match layer {
            "z" => float(t),
            _ => FRAME_REST,
        },
        Some("deaf") => match layer {
            "root" => sway(t),
            _ => FRAME_REST,
        },
        _ => FRAME_REST,
    }
}

/// ¿Se está moviendo el estado `state` en `t_ms`? `true` siempre en los bucles (escuchar, pensar y
/// hablar); en los golpes (aprobar, silenciar, pausa y mareado) solo mientras dura el más largo;
/// `false` en el resto.
pub fn is_moving(state: Option<&str>, t_ms: u32) -> bool {
    match state {
        Some("listening" | "thinking" | "speaking") => true,
        // Aprobar: el lateo de la insignia acaba en 360 + 6×300 = 2160 ms.
        Some("approval") => t_ms < 2160,
        // Silenciar: el pop de la insignia acaba en 360 + 360 = 720 ms.
        Some("muted") => t_ms < 720,
        Some("paused_locked") => t_ms < 1800,
        // Mareado: 5 tramos de 240 ms.
        Some("deaf") => t_ms < 1200,
        _ => false,
    }
}

/// El parpadeo de los ojos: `scaleY` va de 1 a 0,1 y vuelve en 90 + 90 ms; fuera de ese tramo, 1.
pub fn blink_scale(t_ms: u32) -> f32 {
    let t = f64::from(t_ms);
    if t < 90.0 {
        (1.0 - 0.9 * ease_io(t / 90.0)) as f32
    } else if t < 180.0 {
        (0.1 + 0.9 * ease_io((t - 90.0) / 90.0)) as f32
    } else {
        1.0
    }
}

/// `blinkDelayMs` de `model.js`, sin azar: `random` (de 0 a `u32::MAX`) se reparte en el intervalo
/// [12000, 20000] ms. Con 0 da 12000 y con `u32::MAX`, 20000.
pub fn blink_delay_ms(random: u32) -> u32 {
    12_000 + ((u64::from(random) * 8001) / (u64::from(u32::MAX) + 1)) as u32
}

/// Lo que dura un parpadeo entero (90 ms de ida y 90 de vuelta).
const BLINK_MS: u32 = 180;

/// ¿Hay que seguir pintando fotogramas? Mientras el estado se mueve o hay un parpadeo a medias
/// (`blink_t`, ms desde que empezó). En falso, el temporizador de la isla se para (CC-01).
pub fn needs_frames(state: Option<&str>, t_ms: u32, blink_t: Option<u32>) -> bool {
    is_moving(state, t_ms) || blink_t.is_some_and(|t| t < BLINK_MS)
}

/// Lo que la isla tiene que tener armado.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Timers {
    /// El temporizador que pinta fotogramas.
    pub frames: bool,
    /// El disparo del siguiente parpadeo.
    pub blink: bool,
}

/// Qué temporizadores tocan en el estado `state`, `t_ms` ms después de entrar en él y con un parpadeo
/// que empezó hace `blink_t` ms. Sin animaciones, ninguno; el parpadeo solo se programa en reposo.
pub fn timers(state: Option<&str>, animate: bool, t_ms: u32, blink_t: Option<u32>) -> Timers {
    Timers {
        frames: animate && needs_frames(state, t_ms, blink_t),
        blink: animate && state == Some("idle"),
    }
}

/// ¿Hay que volver a entrar en el estado? Se compara `(estado, animaciones)`: el mismo estado repetido
/// no reinicia la animación ni repite su golpe de entrada.
pub fn restarts(shown: (Option<&str>, bool), next: (Option<&str>, bool)) -> bool {
    shown != next
}

/// Reparte los nanosegundos del reloj (menos de 10^9) por todo `u32`, que es lo que espera
/// [`blink_delay_ms`]: sin esto la espera nunca pasaría de unos 14 s.
pub fn blink_random(nanos: u32) -> u32 {
    nanos.wrapping_mul(0x9E37_79B1)
}

/// El SVG de una capa girado `angle` grados sobre el centro del lienzo de 100×100: el renderizador
/// por software de Slint no aplica `transform-rotation`. `None` si no tiene la forma `<svg …>…</svg>`.
// shortcut: gira sobre el centro del lienzo y se vuelve a leer en cada fotograma; solo gira `root`
// (mareado, 1,2 s). Con el pivote propio de una capa que gire, pasar `pivot` aquí.
pub fn rotated_svg(svg: &str, angle: f32) -> Option<String> {
    let open = svg.find("<svg")?;
    let body = open + svg[open..].find('>')? + 1;
    let end = svg.rfind("</svg>").filter(|end| *end >= body)?;
    Some(format!(
        "{}<g transform=\"rotate({angle} 50 50)\">{}</g>{}",
        &svg[..body],
        &svg[body..end],
        &svg[end..]
    ))
}

/// El centro de giro de la capa, en fracción del lado (`PIVOTS` de `character.js`); una capa sin
/// centro propio gira sobre el suyo, (0,5, 0,5).
pub fn pivot(layer: &str) -> (f32, f32) {
    match layer {
        "arcL" => (0.08, 0.52),
        "arcR" => (0.92, 0.52),
        "eyeL" => (0.37, 0.5),
        "eyeR" => (0.63, 0.5),
        "mouth" => (0.5, 0.64),
        "badge" => (0.82, 0.2),
        "sparks" => (0.535, 0.2),
        _ => (0.5, 0.5),
    }
}

/// Una capa ya colocada para pintarla en un fotograma: dónde y de qué tamaño va (en píxeles de la
/// isla), su opacidad y su giro. Sale de [`sprite`] combinando el fotograma de la capa con el de
/// `root` (que mueve o escala toda la postura) y con el parpadeo de los ojos.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Sprite {
    /// Esquina izquierda, en píxeles desde el borde de la caja del personaje.
    pub x: f32,
    /// Esquina superior, en píxeles desde el borde de la caja del personaje.
    pub y: f32,
    /// Ancho en píxeles.
    pub w: f32,
    /// Alto en píxeles.
    pub h: f32,
    /// Opacidad, de 0 a 1.
    pub opacity: f32,
    /// Giro en grados.
    pub angle: f32,
}

/// Dónde queda una capa de tamaño `side` al escalarla `s` alrededor de `pivot` y desplazarla `d`
/// fracciones del lado, en un eje: `(esquina, tamaño)` en píxeles. La escala encoge o estira desde
/// el pivote, así que el punto del pivote no se mueve.
fn placed(pivot: f32, scale: f32, shift: f32, side: f32) -> (f32, f32) {
    let size = side * scale;
    (pivot * side * (1.0 - scale) + shift * side, size)
}

/// La capa `key` colocada para el instante `t_ms` del estado `state`, en una caja de `side` píxeles.
/// Combina el fotograma de la capa con el de `root` (traslado y escala de toda la postura) y, en
/// los ojos (`eyeL`/`eyeR`), el parpadeo `blink_t`. Con `animate` en falso la postura no se mueve:
/// la capa ocupa toda la caja, opaca y sin giro (el reposo para las animaciones desactivadas).
pub fn sprite(
    state: Option<&str>,
    key: &str,
    t_ms: u32,
    blink_t: Option<u32>,
    animate: bool,
    side: f32,
) -> Sprite {
    if !animate {
        return Sprite {
            x: 0.0,
            y: 0.0,
            w: side,
            h: side,
            opacity: 1.0,
            angle: 0.0,
        };
    }
    let layer = frame(state, key, t_ms);
    let root = frame(state, "root", t_ms);
    // El parpadeo solo cierra los ojos: multiplica su escala vertical.
    let blink = match (key, blink_t) {
        ("eyeL" | "eyeR", Some(blink_t)) => blink_scale(blink_t),
        _ => 1.0,
    };
    let (px, py) = pivot(key);
    let (x, w) = placed(px, root.sx * layer.sx, root.dx + layer.dx, side);
    // El eje vertical lleva el parpadeo en la escala y el pivote de la capa.
    let (y, h) = placed(py, root.sy * layer.sy * blink, root.dy + layer.dy, side);
    Sprite {
        x,
        y,
        w,
        h,
        opacity: (root.opacity * layer.opacity).clamp(0.0, 1.0),
        angle: root.angle + layer.angle,
    }
}

/// `pulse` (bucles de escuchar y hablar): la opacidad sube de `from` a 1 y la escala de 1 a `scale`
/// en `ms` ms, y vuelve, sin parar.
fn pulse(t: f64, delay: f64, ms: f64, scale: f64, from: f64) -> Frame {
    let q = ping_pong(t, delay, ms);
    let s = 1.0 + (scale - 1.0) * q;
    frame_f64(0.0, 0.0, s, s, from + (1.0 - from) * q, 0.0)
}

/// `bounce` (puntos de pensar): la opacidad sube de 89/255 a 1 y el punto sube `hop` fracciones del
/// lado en 450 ms, y vuelve, sin parar.
fn bounce(t: f64, delay: f64, hop: f64) -> Frame {
    let q = ping_pong(t, delay, 450.0);
    let from = 89.0 / 255.0;
    frame_f64(0.0, -hop * q, 1.0, 1.0, from + (1.0 - from) * q, 0.0)
}

/// `jump` (el personaje al aprobar): sube 0,1 del lado en 180 ms (`OUT`) y baja en otros 180 (`IO`).
fn jump(t: f64) -> Frame {
    let dy = if t < 180.0 {
        -0.1 * ease_out_quad(t / 180.0)
    } else if t < 360.0 {
        -0.1 + 0.1 * ease_io((t - 180.0) / 180.0)
    } else {
        0.0
    };
    frame_f64(0.0, dy, 1.0, 1.0, 1.0, 0.0)
}

/// `beat` (la insignia al aprobar): la escala late entre 1 y 1,18 con `EASE_IN_OUT_SINE`, tres veces
/// de ida y vuelta (`repeat` 3), tras el retardo.
fn beat(t: f64, delay: f64) -> Frame {
    let h = t - delay;
    if h < 0.0 {
        return FRAME_REST;
    }
    let dur = 300.0;
    let cycles = 6.0; // repeatCount 5 + 1
    if h >= dur * cycles {
        return FRAME_REST;
    }
    let cycle = (h / dur).floor();
    let frac = (h % dur) / dur;
    let q = if cycle as i64 % 2 == 0 {
        ease_io(frac)
    } else {
        ease_io(1.0 - frac)
    };
    let s = 1.0 + (1.18 - 1.0) * q;
    frame_f64(0.0, 0.0, s, s, 1.0, 0.0)
}

/// `close` (los ojos al silenciar): de abiertos a cerrados, la escala Y baja de 1 a 0,1 en 200 ms;
/// después la capa ya es la cerrada, en reposo.
fn close(t: f64, delay: f64) -> Frame {
    let h = t - delay;
    if h < 0.0 || h >= 200.0 {
        return FRAME_REST;
    }
    frame_f64(
        0.0,
        0.0,
        1.0,
        1.0 + (0.1 - 1.0) * ease_io(h / 200.0),
        1.0,
        0.0,
    )
}

/// `pop` (la insignia al silenciar): de escala 0 a 1 en 360 ms con `EASE_OUT_BACK`, tras el retardo.
fn pop(t: f64, delay: f64) -> Frame {
    let h = t - delay;
    if h < 0.0 {
        return frame_f64(0.0, 0.0, 0.0, 0.0, 1.0, 0.0);
    }
    if h >= 360.0 {
        return FRAME_REST;
    }
    let s = ease_out_back(h / 360.0);
    frame_f64(0.0, 0.0, s, s, 1.0, 0.0)
}

/// `float` (la «z» en pausa): sube mientras aparece (540 ms) y sigue subiendo hasta apagarse (1260 ms),
/// las dos con `EASE_OUT_QUAD`; después se queda apagada arriba, como en `character.js`.
fn float(t: f64) -> Frame {
    if t < 0.0 {
        return frame_f64(0.0, 0.0, 1.0, 1.0, 0.0, 0.0);
    }
    if t < 540.0 {
        let p = ease_out_quad(t / 540.0);
        return frame_f64(0.02 * p, -0.05 * p, 1.0, 1.0, p, 0.0);
    }
    let p = ease_out_quad(((t - 540.0) / 1260.0).min(1.0));
    frame_f64(
        0.02 + (0.045 - 0.02) * p,
        -0.05 + (-0.14 + 0.05) * p,
        1.0,
        1.0,
        1.0 - p,
        0.0,
    )
}

/// `sway` (el personaje mareado): gira ±8° y vuelve, dos veces (`repeat` 2) y luego a 0, 240 ms por
/// tramo.
fn sway(t: f64) -> Frame {
    const DUR: f64 = 240.0;
    let targets = [8.0, -8.0, 8.0, -8.0, 0.0];
    let total = DUR * targets.len() as f64;
    if t < 0.0 || t >= total {
        return FRAME_REST;
    }
    let i = (t / DUR).floor() as usize;
    let frac = (t % DUR) / DUR;
    let from = if i == 0 { 0.0 } else { targets[i - 1] };
    let angle = from + (targets[i] - from) * ease_io(frac);
    frame_f64(0.0, 0.0, 1.0, 1.0, 1.0, angle)
}
