//! Piezas puras de la segmentación (F3-U02/U03). Por ahora, el anillo de las últimas tramas.

use std::collections::VecDeque;
use std::fmt;

/// Tramas que guarda el anillo: 10 × 32 ms = 0,32 s de audio previo (F3.1).
pub const RING_FRAMES: usize = 10;

/// Anillo con las últimas `RING_FRAMES` tramas, de la más antigua a la más reciente.
#[derive(Default)]
pub struct Ring {
    frames: VecDeque<Vec<f32>>,
}

impl fmt::Debug for Ring {
    /// Solo la longitud: las muestras no salen ni por un `{:?}` en el registro.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Ring")
            .field("frames", &self.frames.len())
            .finish_non_exhaustive()
    }
}

impl Ring {
    /// Anillo vacío.
    #[must_use]
    pub fn new() -> Ring {
        Ring {
            frames: VecDeque::with_capacity(RING_FRAMES),
        }
    }

    /// Añade una trama; si ya hay `RING_FRAMES`, descarta la más antigua.
    pub fn push(&mut self, frame: &[f32]) {
        if self.frames.len() == RING_FRAMES {
            self.frames.pop_front();
        }
        self.frames.push_back(frame.to_vec());
    }

    /// Vacía el anillo (al relanzar la captura: el audio de antes de la caída no se mezcla).
    pub fn clear(&mut self) {
        self.frames.clear();
    }

    /// Cuántas tramas hay (0..=`RING_FRAMES`).
    #[must_use]
    pub fn len(&self) -> usize {
        self.frames.len()
    }

    /// Sin tramas.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.frames.is_empty()
    }

    /// Las tramas guardadas, de la más antigua a la más reciente.
    pub fn iter(&self) -> impl Iterator<Item = &[f32]> {
        self.frames.iter().map(Vec::as_slice)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Trama de 4 muestras con el valor `v` (el tamaño no importa al anillo).
    fn frame(v: f32) -> Vec<f32> {
        vec![v; 4]
    }

    fn firsts(r: &Ring) -> Vec<f32> {
        r.iter().map(|f| f[0]).collect()
    }

    #[test]
    fn vacio_al_crearse() {
        let r = Ring::new();
        assert!(r.is_empty());
        assert_eq!(r.len(), 0);
        assert_eq!(r.iter().count(), 0);
    }

    #[test]
    fn con_menos_de_10_guarda_las_que_hay_en_orden() {
        let mut r = Ring::new();
        for i in 0..3 {
            r.push(&frame(i as f32));
        }
        assert_eq!(r.len(), 3);
        assert_eq!(firsts(&r), vec![0.0, 1.0, 2.0]);
    }

    #[test]
    fn con_exactamente_10_guarda_las_10() {
        let mut r = Ring::new();
        for i in 0..RING_FRAMES {
            r.push(&frame(i as f32));
        }
        assert_eq!(r.len(), RING_FRAMES);
        assert_eq!(firsts(&r)[0], 0.0);
    }

    #[test]
    fn con_mas_de_10_guarda_las_10_ultimas_en_orden() {
        let mut r = Ring::new();
        for i in 0..25 {
            r.push(&frame(i as f32));
        }
        assert_eq!(r.len(), 10);
        let want: Vec<f32> = (15..25).map(|i| i as f32).collect();
        assert_eq!(firsts(&r), want);
    }

    #[test]
    fn push_copia_la_trama_completa() {
        let mut r = Ring::new();
        r.push(&[0.5, -0.5, 0.25]);
        assert_eq!(r.iter().next(), Some(&[0.5, -0.5, 0.25][..]));
    }

    #[test]
    fn clear_lo_vacia_y_se_puede_seguir_usando() {
        let mut r = Ring::new();
        for i in 0..5 {
            r.push(&frame(i as f32));
        }
        r.clear();
        assert!(r.is_empty());
        r.push(&frame(9.0));
        assert_eq!(firsts(&r), vec![9.0]);
    }

    #[test]
    fn debug_solo_muestra_la_longitud() {
        let mut r = Ring::new();
        r.push(&[0.123_456, 0.654_321]);
        let shown = format!("{r:?}");
        assert!(shown.contains("frames: 1"), "{shown}");
        assert!(
            !shown.contains("0.123") && !shown.contains("0.654"),
            "{shown}"
        );
    }
}
