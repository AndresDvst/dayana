//! Posición de la isla en la pantalla (RF-06.12, ADR-76). La isla tiene su copia en `model.js`
//! (`islandOrigin`), comprobada con `extension/…/tests/island_origin_cases.tsv`.

/// Margen entre la isla y el borde del área de trabajo, en píxeles. En GNOME son 8 px por la línea
/// superior de Wayland; en Windows va pegada al borde.
const MARGIN: i32 = if cfg!(windows) { 0 } else { 8 };

/// Área de trabajo en píxeles; `w` y `h` ≥ 0.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

/// Tamaño de la isla en píxeles; `w` y `h` ≥ 0.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Size {
    pub w: i32,
    pub h: i32,
}

/// Esquina superior izquierda, en las mismas coordenadas que el [`Rect`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Point {
    pub x: i32,
    pub y: i32,
}

/// Borde de la pantalla junto al que va la isla: `[ui] island_position` de `config.toml`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum IslandPosition {
    #[default]
    Top,
    Right,
    Bottom,
    Left,
}

impl IslandPosition {
    pub const ALL: [IslandPosition; 4] = [
        IslandPosition::Top,
        IslandPosition::Right,
        IslandPosition::Bottom,
        IslandPosition::Left,
    ];

    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            IslandPosition::Top => "top",
            IslandPosition::Right => "right",
            IslandPosition::Bottom => "bottom",
            IslandPosition::Left => "left",
        }
    }

    /// `None` si no es uno de los cuatro nombres; qué hacer entonces lo decide quien lee.
    #[must_use]
    pub fn parse(value: &str) -> Option<IslandPosition> {
        IslandPosition::ALL
            .into_iter()
            .find(|p| p.as_str() == value)
    }
}

/// Esquina superior izquierda de una isla de `size` dentro de `work_area`, a [`MARGIN`] del borde
/// elegido y centrada en el otro eje (hacia abajo). Si no cabe con margen a los dos lados, se pega
/// al principio del área con el margen. Precondición: tamaños ≥ 0; valores extremos no entran en
/// pánico (se calcula en `i64` y el resultado se satura a `i32`).
#[must_use]
pub fn island_origin(work_area: Rect, size: Size, position: IslandPosition) -> Point {
    let margin = i64::from(MARGIN);
    let fits = |room: i32, len: i32| i64::from(len) + 2 * margin <= i64::from(room);
    let near = |start: i32| i64::from(start) + margin;
    let center = |start: i32, room: i32, len: i32| {
        if fits(room, len) {
            i64::from(start) + (i64::from(room) - i64::from(len)).div_euclid(2)
        } else {
            near(start)
        }
    };
    let far = |start: i32, room: i32, len: i32| {
        if fits(room, len) {
            i64::from(start) + i64::from(room) - i64::from(len) - margin
        } else {
            near(start)
        }
    };
    let Rect { x, y, w, h } = work_area;
    let (px, py) = match position {
        IslandPosition::Top => (center(x, w, size.w), near(y)),
        IslandPosition::Bottom => (center(x, w, size.w), far(y, h, size.h)),
        IslandPosition::Left => (near(x), center(y, h, size.h)),
        IslandPosition::Right => (far(x, w, size.w), center(y, h, size.h)),
    };
    let to_i32 = |v: i64| i32::try_from(v).unwrap_or(if v < 0 { i32::MIN } else { i32::MAX });
    Point {
        x: to_i32(px),
        y: to_i32(py),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extreme_values_saturate_without_panicking() {
        let huge = Rect {
            x: i32::MAX,
            y: i32::MIN,
            w: i32::MAX,
            h: i32::MAX,
        };
        let full = Size {
            w: i32::MAX,
            h: i32::MAX,
        };
        // Ninguna combinación entra en pánico por desbordamiento.
        let all: Vec<Point> = IslandPosition::ALL
            .into_iter()
            .flat_map(|p| {
                [
                    island_origin(huge, Size { w: 0, h: 0 }, p),
                    island_origin(huge, full, p),
                ]
            })
            .collect();
        assert_eq!(all.len(), 8);
        // x + w/2 pasa de i32::MAX: se satura.
        assert_eq!(
            island_origin(huge, Size { w: 0, h: 0 }, IslandPosition::Top),
            Point {
                x: i32::MAX,
                y: i32::MIN + MARGIN
            }
        );
        // No cabe: x + 8 también se satura.
        assert_eq!(island_origin(huge, full, IslandPosition::Right).x, i32::MAX);
    }
}
