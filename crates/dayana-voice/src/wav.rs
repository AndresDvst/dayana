//! WAV de 16 bits y el pitido de «te oigo» (F3-U05; CC-10.3). Puro: no toca disco ni procesos.

/// Frecuencia de muestreo del pitido.
pub const BEEP_RATE: u32 = 16_000;
/// Duración del pitido, en milisegundos.
pub const BEEP_MS: u32 = 150;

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

/// Tono de `BEEP_MS` a `BEEP_RATE`, con subida y bajada para que no chasquee: empieza y acaba en 0.
#[must_use]
pub fn beep() -> Vec<f32> {
    const HZ: f32 = 880.0;
    const VOLUME: f32 = 0.4;
    let n = (BEEP_RATE * BEEP_MS / 1000) as usize;
    let last = (n - 1) as f32;
    (0..n)
        .map(|i| {
            let t = i as f32;
            // Envolvente de seno, 0 en los extremos: sin el chasquido de un corte seco. `sin(π)` en
            // f32 no da 0 exacto, por eso el último va aparte.
            let envelope = if i + 1 == n {
                0.0
            } else {
                (std::f32::consts::PI * t / last).sin()
            };
            let tone = (2.0 * std::f32::consts::PI * HZ * t / BEEP_RATE as f32).sin();
            VOLUME * envelope * tone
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

    #[test]
    fn el_pitido_esta_fijado_en_150_ms_a_16_khz() {
        assert_eq!((BEEP_MS, BEEP_RATE), (150, 16_000));
    }

    #[test]
    fn el_pitido_dura_lo_fijado_y_empieza_y_acaba_en_cero() {
        let s = beep();
        assert_eq!(s.len(), (BEEP_RATE * BEEP_MS / 1000) as usize);
        assert_eq!(s.first().copied(), Some(0.0));
        assert_eq!(s.last().copied(), Some(0.0));
    }

    #[test]
    fn el_pitido_suena_sin_pasarse_ni_dar_saltos() {
        let s = beep();
        let peak = s.iter().fold(0.0_f32, |m, x| m.max(x.abs()));
        assert!(peak > 0.1 && peak <= 1.0, "pico {peak}");
        let jump = s
            .windows(2)
            .fold(0.0_f32, |m, w| m.max((w[1] - w[0]).abs()));
        assert!(jump < 0.25, "salto brusco de {jump}: chasquearía");
    }
}
