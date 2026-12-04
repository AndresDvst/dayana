//! Reproductor PCM por la salida por defecto, con parada inmediata.
//!
//! Lo puro es `PcmCursor`: trocea el PCM en tramas enteras y mira la señal de parada en cada trozo.
//! `WasapiPlayer` (solo Windows) lo usa en el bucle de escritura de WASAPI (modo compartido con eventos
//! y `AUTOCONVERTPCM`: se pide el formato de Piper, i16 mono, y Windows lo convierte). El `Speaker`
//! con Piper va en W-09b.
//!
//! ESQUELETO (RED): `PcmCursor` es `todo!()` y `WasapiPlayer::play` devuelve un error.

use std::io;
use std::sync::atomic::AtomicBool;

/// Siguiente paso del bucle de escritura.
#[derive(Debug, Eq, PartialEq)]
pub enum Next<'a> {
    /// Tramas enteras para escribir ahora.
    Data(&'a [u8]),
    /// No queda nada por escribir.
    Finished,
    /// Alguien pidió parar: no se escribe nada más.
    Stopped,
}

/// Cómo terminó una reproducción.
#[derive(Debug, Eq, PartialEq)]
pub enum PlayOutcome {
    Finished,
    Stopped,
}

/// Cursor sobre un PCM de tramas de `frame_bytes` bytes.
pub struct PcmCursor<'a> {
    _pcm: &'a [u8],
}

impl<'a> PcmCursor<'a> {
    /// `InvalidInput` si `frame_bytes` es 0 o el PCM no es un número entero de tramas.
    pub fn new(_pcm: &'a [u8], _frame_bytes: usize) -> io::Result<PcmCursor<'a>> {
        todo!("W-09a 2b GREEN")
    }

    /// Hasta `max_frames` tramas más (no más de las que quedan). Mira `stop` antes de cada trozo:
    /// con la señal puesta devuelve `Stopped`, y lo sigue haciendo.
    pub fn next_chunk(&mut self, _max_frames: usize, _stop: &AtomicBool) -> Next<'a> {
        todo!("W-09a 2b GREEN")
    }
}

/// Reproducción de un PCM i16 mono (el de Piper). Una por objeto: `stop` desde otro hilo la corta.
#[cfg(windows)]
pub struct WasapiPlayer {
    _pcm: Vec<u8>,
    _sample_rate: u32,
    stop: AtomicBool,
}

#[cfg(windows)]
impl WasapiPlayer {
    /// `pcm`: i16 little-endian mono a `sample_rate` Hz.
    #[must_use]
    pub fn new(pcm: Vec<u8>, sample_rate: u32) -> WasapiPlayer {
        WasapiPlayer {
            _pcm: pcm,
            _sample_rate: sample_rate,
            stop: AtomicBool::new(false),
        }
    }

    /// Reproduce hasta el final o hasta `stop`. Bloquea al que llama (W-09b lo lleva a un hilo).
    /// Error claro, nunca un pánico, si no hay salida de audio.
    pub fn play(&self) -> io::Result<PlayOutcome> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "WasapiPlayer: esqueleto sin implementar",
        ))
    }

    /// Corta la reproducción al momento (el bucle mira la señal en cada trozo). Vale desde cualquier hilo.
    pub fn stop(&self) {
        self.stop.store(true, std::sync::atomic::Ordering::SeqCst);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::Ordering;

    use super::*;

    fn pcm(frames: usize) -> Vec<u8> {
        (0..frames * 2)
            .map(|i| u8::try_from(i % 251).unwrap())
            .collect()
    }

    fn data<'a>(n: Next<'a>) -> &'a [u8] {
        match n {
            Next::Data(d) => d,
            other => panic!("se esperaban datos y salió {other:?}"),
        }
    }

    #[test]
    fn trocea_en_tramas_enteras_y_acaba() {
        let p = pcm(10);
        let stop = AtomicBool::new(false);
        let mut c = PcmCursor::new(&p, 2).unwrap();
        assert_eq!(data(c.next_chunk(4, &stop)).len(), 8);
        assert_eq!(data(c.next_chunk(4, &stop)).len(), 8);
        assert_eq!(data(c.next_chunk(4, &stop)).len(), 4);
        assert_eq!(c.next_chunk(4, &stop), Next::Finished);
        assert_eq!(c.next_chunk(4, &stop), Next::Finished);
    }

    #[test]
    fn los_trozos_juntos_son_el_pcm_original() {
        let p = pcm(37);
        let stop = AtomicBool::new(false);
        let mut c = PcmCursor::new(&p, 2).unwrap();
        let mut out = Vec::new();
        while let Next::Data(d) = c.next_chunk(5, &stop) {
            assert_eq!(d.len() % 2, 0, "tramas enteras");
            out.extend_from_slice(d);
        }
        assert_eq!(out, p);
    }

    #[test]
    fn pide_mas_de_lo_que_queda_y_recibe_solo_el_resto() {
        let p = pcm(3);
        let stop = AtomicBool::new(false);
        let mut c = PcmCursor::new(&p, 2).unwrap();
        assert_eq!(data(c.next_chunk(1000, &stop)), p.as_slice());
        assert_eq!(c.next_chunk(1000, &stop), Next::Finished);
    }

    #[test]
    fn pcm_vacio_acaba_sin_escribir() {
        let stop = AtomicBool::new(false);
        let mut c = PcmCursor::new(&[], 2).unwrap();
        assert_eq!(c.next_chunk(4, &stop), Next::Finished);
    }

    #[test]
    fn parar_antes_de_empezar_no_escribe_nada() {
        let p = pcm(10);
        let stop = AtomicBool::new(true);
        let mut c = PcmCursor::new(&p, 2).unwrap();
        assert_eq!(c.next_chunk(4, &stop), Next::Stopped);
    }

    #[test]
    fn parar_a_mitad_corta_en_el_siguiente_trozo_y_se_queda_parado() {
        let p = pcm(10);
        let stop = AtomicBool::new(false);
        let mut c = PcmCursor::new(&p, 2).unwrap();
        assert_eq!(data(c.next_chunk(4, &stop)).len(), 8);
        stop.store(true, Ordering::SeqCst);
        assert_eq!(c.next_chunk(4, &stop), Next::Stopped);
        assert_eq!(c.next_chunk(4, &stop), Next::Stopped);
    }

    #[test]
    fn rechaza_tramas_de_cero_bytes_y_pcm_partido() {
        assert_eq!(
            PcmCursor::new(&[1, 2], 0).err().map(|e| e.kind()),
            Some(io::ErrorKind::InvalidInput)
        );
        assert_eq!(
            PcmCursor::new(&[1, 2, 3], 2).err().map(|e| e.kind()),
            Some(io::ErrorKind::InvalidInput)
        );
    }

    // --- Wine (sin audio real) ---

    #[cfg(windows)]
    #[test]
    fn parar_antes_de_reproducir_nunca_termina_como_finished() {
        let p = WasapiPlayer::new(pcm(1000), 22_050);
        p.stop();
        match p.play() {
            Ok(outcome) => assert_eq!(outcome, PlayOutcome::Stopped),
            Err(e) => assert!(!e.to_string().is_empty(), "error claro sin salida de audio"),
        }
    }

    #[cfg(windows)]
    #[test]
    fn el_reproductor_se_comparte_entre_hilos() {
        fn needs<T: Send + Sync>() {}
        needs::<WasapiPlayer>();
    }

    // --- PC real (sin elevar; solo silencio: ceros, nada audible) ---

    #[cfg(windows)]
    #[test]
    #[ignore = "PC real: abre la salida por defecto y reproduce 200 ms de silencio"]
    fn reproduce_200_ms_de_silencio_y_acaba() {
        let rate = 22_050u32;
        let silence = vec![0u8; usize::try_from(rate / 5).unwrap() * 2];
        let t = std::time::Instant::now();
        assert_eq!(
            WasapiPlayer::new(silence, rate).play().unwrap(),
            PlayOutcome::Finished
        );
        assert!(
            t.elapsed() < std::time::Duration::from_secs(3),
            "{:?}",
            t.elapsed()
        );
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "PC real: abre la salida por defecto y reproduce silencio hasta que stop lo corta"]
    fn stop_corta_al_momento_un_silencio_largo() {
        use std::sync::Arc;
        use std::time::{Duration, Instant};
        let rate = 22_050u32;
        let ten_seconds = vec![0u8; usize::try_from(rate).unwrap() * 2 * 10];
        let player = Arc::new(WasapiPlayer::new(ten_seconds, rate));
        let p = Arc::clone(&player);
        let h = std::thread::spawn(move || p.play());
        std::thread::sleep(Duration::from_millis(300));
        assert!(!h.is_finished(), "sigue sonando (silencio) antes del stop");
        let t = Instant::now();
        player.stop();
        assert_eq!(h.join().unwrap().unwrap(), PlayOutcome::Stopped);
        assert!(
            t.elapsed() < Duration::from_millis(500),
            "corta al momento: {:?}",
            t.elapsed()
        );
    }
}
