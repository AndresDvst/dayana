//! W-P8 (RF-06.12, ADR-76), fase RED: la geometría de la posición de la isla. La tabla
//! `island_origin_cases.tsv` es la misma que lee `tests/shared.test.js` de la isla, para que las dos
//! copias (Rust y JS) no divergan sin que nada falle.
//!
//! Contrato: `dayana_common::island::{Rect{x,y,w,h}, Size{w,h}, Point{x,y}, IslandPosition, island_origin}`,
//! todo en `i32`; `IslandPosition::{ALL, as_str, parse}` con `parse` de un texto desconocido = `None`
//! (la tabla, como `config.toml`, lo trata como `Top`).
//!
//! La tabla es el contrato de GNOME con `model.js`: solo se comprueba fuera de Windows. En Windows la
//! isla va pegada al borde y se comprueba con casos propios.

#![allow(clippy::expect_used)] // en pruebas, un fallo de preparación debe abortar con mensaje

#[cfg(not(windows))]
use dayana_common::island::{IslandPosition, Point, Rect, Size, island_origin};

/// Las líneas de un .tsv de la isla (sin comentarios ni vacías), partidas por el tabulador.
#[cfg(not(windows))]
fn cases(text: &str) -> Vec<Vec<String>> {
    text.lines()
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(|l| l.split('\t').map(str::to_owned).collect())
        .collect()
}

#[cfg(not(windows))]
fn ints(field: &str) -> Vec<i32> {
    field
        .split(' ')
        .map(|n| n.parse().expect("entero en la tabla"))
        .collect()
}

#[cfg(not(windows))]
#[test]
fn island_origin_matches_the_shared_table() {
    let rows = cases(include_str!(
        "../../../extension/dayana@andresdvst.github.io/tests/island_origin_cases.tsv"
    ));
    assert_eq!(rows.len(), 29, "la tabla trae 29 casos");
    for row in rows {
        assert_eq!(row.len(), 4, "cuatro columnas: {row:?}");
        let (wa, sz, want) = (ints(&row[1]), ints(&row[2]), ints(&row[3]));
        let area = Rect {
            x: wa[0],
            y: wa[1],
            w: wa[2],
            h: wa[3],
        };
        let size = Size { w: sz[0], h: sz[1] };
        let got = island_origin(
            area,
            size,
            IslandPosition::parse(&row[0]).unwrap_or_default(),
        );
        assert_eq!(
            got,
            Point {
                x: want[0],
                y: want[1]
            },
            "{row:?}"
        );
    }
}

#[cfg(not(windows))]
#[test]
fn the_position_names_are_the_four_valid_ones_in_order() {
    let valid: Vec<String> = cases(include_str!(
        "../../../extension/dayana@andresdvst.github.io/tests/island_position_names.tsv"
    ))
    .into_iter()
    .map(|r| r[0].clone())
    .collect();
    assert_eq!(valid, ["top", "right", "bottom", "left"]);
    let all: Vec<&str> = IslandPosition::ALL.iter().map(|p| p.as_str()).collect();
    assert_eq!(all, valid);
}

#[cfg(not(windows))]
#[test]
fn parse_round_trips_and_an_unknown_text_is_none() {
    for p in IslandPosition::ALL {
        assert_eq!(IslandPosition::parse(p.as_str()), Some(p));
    }
    for raw in ["bogus", "", "TOP", " top", "top\n"] {
        assert_eq!(IslandPosition::parse(raw), None, "{raw:?}");
    }
}

/// En Windows la isla va pegada al borde (margen 0, RF-06.12): sin la línea superior de Wayland que en
/// GNOME exige los 8 px. Área 1366x728, isla 240x40.
#[cfg(windows)]
#[test]
fn island_origin_docks_flush_to_the_border_on_windows() {
    use dayana_common::island::{IslandPosition, Point, Rect, Size, island_origin};

    let area = Rect {
        x: 0,
        y: 0,
        w: 1366,
        h: 728,
    };
    let size = Size { w: 240, h: 40 };
    let cases = [
        (IslandPosition::Top, Point { x: 563, y: 0 }),
        (IslandPosition::Bottom, Point { x: 563, y: 688 }),
        (IslandPosition::Left, Point { x: 0, y: 344 }),
        (IslandPosition::Right, Point { x: 1126, y: 344 }),
    ];
    for (position, want) in cases {
        assert_eq!(island_origin(area, size, position), want, "{position:?}");
    }
}
