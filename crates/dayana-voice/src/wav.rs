//! WAV de 16 bits (F3-U05). Puro: no toca disco ni procesos.

/// WAV mono de 16 bits con cabecera de 44 bytes. Los valores fuera de [-1, 1] se recortan y NaN es
/// silencio (0). `None`
/// si los tamaños de la cabecera no caben en 32 bits (audio de más de ~4 GiB o `rate` enorme).
#[must_use]
pub fn wav_bytes(samples: &[f32], rate: u32) -> Option<Vec<u8>> {
    let data = u32::try_from(samples.len()).ok()?.checked_mul(2)?;
    let riff = data.checked_add(36)?;
    let bytes_per_second = rate.checked_mul(2)?;
    let mut b = Vec::with_capacity(44 + samples.len() * 2);
    b.extend_from_slice(b"RIFF");
    b.extend_from_slice(&riff.to_le_bytes());
    b.extend_from_slice(b"WAVEfmt ");
    b.extend_from_slice(&16u32.to_le_bytes());
    b.extend_from_slice(&1u16.to_le_bytes()); // PCM
    b.extend_from_slice(&1u16.to_le_bytes()); // mono
    b.extend_from_slice(&rate.to_le_bytes());
    b.extend_from_slice(&bytes_per_second.to_le_bytes());
    b.extend_from_slice(&2u16.to_le_bytes());
    b.extend_from_slice(&16u16.to_le_bytes());
    b.extend_from_slice(b"data");
    b.extend_from_slice(&data.to_le_bytes());
    for x in samples {
        // `as` satura y lleva NaN a 0.
        let v = (x.clamp(-1.0, 1.0) * f32::from(i16::MAX)).round() as i16;
        b.extend_from_slice(&v.to_le_bytes());
    }
    Some(b)
}

/// Barrido de `from_hz` a `to_hz` en `ms` milisegundos, a 16 kHz mono (MB-18). Con rampas de
/// 10 ms al principio y al final, que empiezan y acaban en 0, para que no haga clic.
#[must_use]
pub fn tone(from_hz: f32, to_hz: f32, ms: u32) -> Vec<f32> {
    const RATE: f32 = 16_000.0;
    const FADE: f32 = 160.0;
    let n = ms as usize * 16;
    let total = n as f32 / RATE;
    (0..n)
        .map(|i| {
            let t = i as f32 / RATE;
            // La fase es la integral de la frecuencia, que cambia en línea recta.
            let phase = 2.0
                * std::f32::consts::PI
                * (from_hz * t + (to_hz - from_hz) * t * t / (2.0 * total));
            let edge = i.min(n - 1 - i) as f32;
            0.5 * (edge / FADE).min(1.0) * phase.sin()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn u16_at(b: &[u8], i: usize) -> u16 {
        u16::from_le_bytes([b[i], b[i + 1]])
    }

    fn u32_at(b: &[u8], i: usize) -> u32 {
        u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]])
    }

    fn sample_at(b: &[u8], n: usize) -> i16 {
        i16::from_le_bytes([b[44 + 2 * n], b[45 + 2 * n]])
    }

    #[test]
    fn la_cabecera_es_riff_wave_mono_de_16_bits() {
        let b = wav_bytes(&[0.0, 0.25, -0.25], 16_000).expect("cabe");
        assert_eq!(b.len(), 44 + 6);
        assert_eq!(&b[0..4], b"RIFF");
        assert_eq!(u32_at(&b, 4), 36 + 6, "tamaño del RIFF");
        assert_eq!(&b[8..16], b"WAVEfmt ");
        assert_eq!(u32_at(&b, 16), 16, "tamaño de fmt");
        assert_eq!(u16_at(&b, 20), 1, "PCM");
        assert_eq!(u16_at(&b, 22), 1, "mono");
        assert_eq!(u32_at(&b, 24), 16_000, "frecuencia");
        assert_eq!(u32_at(&b, 28), 32_000, "bytes por segundo");
        assert_eq!(u16_at(&b, 32), 2, "alineación de bloque");
        assert_eq!(u16_at(&b, 34), 16, "bits");
        assert_eq!(&b[36..40], b"data");
        assert_eq!(u32_at(&b, 40), 6, "tamaño de los datos");
    }

    #[test]
    fn la_frecuencia_se_escribe_tal_cual() {
        let b = wav_bytes(&[0.0], 22_050).expect("cabe");
        assert_eq!(u32_at(&b, 24), 22_050);
        assert_eq!(u32_at(&b, 28), 44_100);
    }

    #[test]
    fn sin_muestras_queda_solo_la_cabecera() {
        let b = wav_bytes(&[], 16_000).expect("cabe");
        assert_eq!(b.len(), 44);
        assert_eq!(u32_at(&b, 4), 36);
        assert_eq!(u32_at(&b, 40), 0);
    }

    #[test]
    fn los_valores_fuera_de_rango_se_recortan() {
        let b =
            wav_bytes(&[2.0, -2.0, 1.0, 0.0, 0.5, f32::INFINITY, f32::NAN], 16_000).expect("cabe");
        assert_eq!(sample_at(&b, 0), i16::MAX);
        assert!(sample_at(&b, 1) <= -i16::MAX, "{}", sample_at(&b, 1));
        assert_eq!(sample_at(&b, 2), i16::MAX);
        assert_eq!(sample_at(&b, 3), 0);
        assert!((i32::from(sample_at(&b, 4)) - 16_384).abs() <= 1);
        assert_eq!(sample_at(&b, 5), i16::MAX, "infinito se recorta");
        assert_eq!(sample_at(&b, 6), 0, "NaN es silencio");
    }

    #[test]
    fn una_frecuencia_que_desborda_la_cabecera_da_none() {
        assert!(wav_bytes(&[0.0], u32::MAX).is_none());
        assert!(wav_bytes(&[0.0], u32::MAX / 2 + 1).is_none());
        assert!(wav_bytes(&[0.0], u32::MAX / 2).is_some());
    }

    // ---- tone (MB-18): el sonido de empezar (sube) y el de dejar de escuchar (baja) ----
    // Contrato supuesto: `tone(from_hz: f32, to_hz: f32, ms: u32) -> Vec<f32>` a 16 kHz mono.

    /// Cambios de signo de `x`: una medida barata de la frecuencia.
    fn crossings(x: &[f32]) -> usize {
        x.windows(2)
            .filter(|w| (w[0] < 0.0) != (w[1] < 0.0) && w[0] != 0.0)
            .count()
    }

    #[test]
    fn tone_dura_lo_pedido_a_16_khz() {
        assert_eq!(tone(600.0, 900.0, 150).len(), 2400);
        assert_eq!(tone(900.0, 600.0, 100).len(), 1600);
    }

    #[test]
    fn tone_empieza_y_acaba_en_cero_para_que_no_haga_clic() {
        for (a, b) in [(600.0, 900.0), (900.0, 600.0)] {
            let t = tone(a, b, 150);
            assert!(t[0].abs() < 1e-3, "empieza en {}", t[0]);
            assert!(t[t.len() - 1].abs() < 1e-3, "acaba en {}", t[t.len() - 1]);
        }
    }

    #[test]
    fn tone_queda_en_rango_suena_y_no_tiene_nan() {
        for (a, b) in [(600.0, 900.0), (900.0, 600.0)] {
            let t = tone(a, b, 150);
            assert!(t.iter().all(|x| x.is_finite() && (-1.0..=1.0).contains(x)));
            let peak = t.iter().fold(0.0f32, |m, x| m.max(x.abs()));
            assert!(peak > 0.1, "casi silencio: pico {peak}");
        }
    }

    #[test]
    fn tone_que_sube_tiene_mas_ciclos_al_final_y_el_que_baja_al_reves() {
        let up = tone(500.0, 1500.0, 200);
        let (a, b) = up.split_at(up.len() / 2);
        assert!(
            crossings(b) > crossings(a),
            "sube: {} -> {}",
            crossings(a),
            crossings(b)
        );
        let down = tone(1500.0, 500.0, 200);
        let (a, b) = down.split_at(down.len() / 2);
        assert!(
            crossings(a) > crossings(b),
            "baja: {} -> {}",
            crossings(a),
            crossings(b)
        );
    }

    #[test]
    fn tone_con_cero_ms_queda_vacio_y_sirve_de_wav() {
        assert!(tone(600.0, 900.0, 0).is_empty());
    }

    #[test]
    fn tone_cabe_siempre_en_un_wav() {
        let t = tone(600.0, 900.0, 150);
        let b = wav_bytes(&t, 16_000).expect("cabe");
        assert_eq!(b.len(), 44 + 2 * t.len());
    }
}
