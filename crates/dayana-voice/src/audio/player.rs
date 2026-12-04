//! Reproductor PCM por la salida por defecto, con parada inmediata.
//!
//! Lo puro es `PcmCursor`: trocea el PCM en tramas enteras y mira la señal de parada en cada trozo.
//! `WasapiPlayer` (solo Windows) lo usa en el bucle de escritura de WASAPI (modo compartido con eventos
//! y `AUTOCONVERTPCM`: se pide el formato de Piper, i16 mono, y Windows lo convierte). El `Speaker`
//! con Piper va en W-09b.

use std::io;
use std::sync::atomic::{AtomicBool, Ordering};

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
    pcm: &'a [u8],
    frame_bytes: usize,
    pos: usize,
}

impl<'a> PcmCursor<'a> {
    /// `InvalidInput` si `frame_bytes` es 0 o el PCM no es un número entero de tramas.
    pub fn new(pcm: &'a [u8], frame_bytes: usize) -> io::Result<PcmCursor<'a>> {
        if frame_bytes == 0 || !pcm.len().is_multiple_of(frame_bytes) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "el PCM no es un número entero de tramas",
            ));
        }
        Ok(PcmCursor {
            pcm,
            frame_bytes,
            pos: 0,
        })
    }

    /// Hasta `max_frames` tramas más (no más de las que quedan). Mira `stop` antes de cada trozo:
    /// con la señal puesta devuelve `Stopped`, y lo sigue haciendo.
    pub fn next_chunk(&mut self, max_frames: usize, stop: &AtomicBool) -> Next<'a> {
        if stop.load(Ordering::SeqCst) {
            return Next::Stopped;
        }
        let left = self.pcm.len() - self.pos;
        if left == 0 {
            return Next::Finished;
        }
        let bytes = (max_frames.saturating_mul(self.frame_bytes)).min(left);
        let chunk = &self.pcm[self.pos..self.pos + bytes];
        self.pos += bytes;
        Next::Data(chunk)
    }
}

/// Bytes de una trama i16 mono.
#[cfg(windows)]
const FRAME_BYTES: usize = 2;
/// Búfer pedido a WASAPI (100 ns por unidad): 100 ms.
#[cfg(windows)]
const BUFFER_HNS: i64 = 1_000_000;
/// Tope para que el búfer se vacíe al final (el búfer es de 100 ms).
#[cfg(windows)]
const DRAIN_LIMIT: std::time::Duration = std::time::Duration::from_secs(2);

/// Reproducción de un PCM i16 mono (el de Piper). Una por objeto: `stop` desde otro hilo la corta.
#[cfg(windows)]
pub struct WasapiPlayer {
    pcm: Vec<u8>,
    sample_rate: u32,
    stop: AtomicBool,
}

#[cfg(windows)]
impl WasapiPlayer {
    /// `pcm`: i16 little-endian mono a `sample_rate` Hz.
    #[must_use]
    pub fn new(pcm: Vec<u8>, sample_rate: u32) -> WasapiPlayer {
        WasapiPlayer {
            pcm,
            sample_rate,
            stop: AtomicBool::new(false),
        }
    }

    /// Reproduce hasta el final o hasta `stop`. Bloquea al que llama (W-09b lo lleva a un hilo).
    /// Error claro, nunca un pánico, si no hay salida de audio.
    pub fn play(&self) -> io::Result<PlayOutcome> {
        let mut cursor = PcmCursor::new(&self.pcm, FRAME_BYTES)?;
        // La señal es permanente: si ya está puesta, ni se abre el dispositivo.
        if self.stop.load(Ordering::SeqCst) {
            return Ok(PlayOutcome::Stopped);
        }
        let _com = super::ComGuard::init()?;
        play_stream(&mut cursor, self.sample_rate, &self.stop)
    }

    /// Corta la reproducción al momento (el bucle mira la señal en cada trozo). Vale desde cualquier hilo.
    pub fn stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

/// Abre la salida por defecto y escribe el PCM por eventos. Los objetos COM se sueltan al volver.
#[cfg(windows)]
fn play_stream(
    cursor: &mut PcmCursor<'_>,
    sample_rate: u32,
    stop: &AtomicBool,
) -> io::Result<PlayOutcome> {
    use std::time::Instant;

    use wasapi::{DeviceEnumerator, Direction, SampleType, StreamMode, WaveFormat};

    use super::{NO_EVENT_LIMIT, wasapi_err as werr};

    let device = DeviceEnumerator::new()
        .and_then(|e| e.get_default_device(&Direction::Render))
        .map_err(|e| werr("salida de audio por defecto", e))?;
    let mut client = device
        .get_iaudioclient()
        .map_err(|e| werr("IAudioClient", e))?;
    let format = WaveFormat::new(16, 16, &SampleType::Int, sample_rate as usize, 1, None);
    let mode = StreamMode::EventsShared {
        autoconvert: true,
        buffer_duration_hns: BUFFER_HNS,
    };
    client
        .initialize_client(&format, &Direction::Render, &mode)
        .map_err(|e| werr("Initialize", e))?;
    let event = client
        .set_get_eventhandle()
        .map_err(|e| werr("SetEventHandle", e))?;
    let render = client
        .get_audiorenderclient()
        .map_err(|e| werr("IAudioRenderClient", e))?;

    // Un trozo: lo que quepa ahora. `Some` = ya no hay más que escribir.
    let mut pump = || -> io::Result<Option<PlayOutcome>> {
        let space = client
            .get_available_space_in_frames()
            .map_err(|e| werr("GetCurrentPadding", e))?;
        match cursor.next_chunk(space as usize, stop) {
            Next::Data(d) => {
                render
                    .write_to_device(d.len() / FRAME_BYTES, d, None)
                    .map_err(|e| werr("write", e))?;
                Ok(None)
            }
            Next::Finished => Ok(Some(PlayOutcome::Finished)),
            Next::Stopped => Ok(Some(PlayOutcome::Stopped)),
        }
    };

    // Se llena el búfer antes de arrancar (documentación de WASAPI).
    let mut next = pump()?;
    client.start_stream().map_err(|e| werr("Start", e))?;
    let mut idle = Instant::now();
    let mut outcome = loop {
        if let Some(o) = next {
            break o;
        }
        // `Err` = sin evento en 100 ms: se sigue, con tope por si el dispositivo murió.
        if event.wait_for_event(100).is_ok() {
            idle = Instant::now();
        } else if idle.elapsed() > NO_EVENT_LIMIT {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "el dispositivo de audio no responde",
            ));
        }
        next = pump()?;
    };

    // Se escribió todo: se espera a que suene (relleno 0), salvo parada, con tope.
    let deadline = Instant::now() + DRAIN_LIMIT;
    while outcome == PlayOutcome::Finished {
        if stop.load(Ordering::SeqCst) {
            outcome = PlayOutcome::Stopped;
        } else if client
            .get_current_padding()
            .map_err(|e| werr("GetCurrentPadding", e))?
            == 0
        {
            break;
        } else if Instant::now() > deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "el dispositivo de audio no vació el búfer",
            ));
        } else {
            // Si no hay evento, el tope de arriba corta el bucle.
            event.wait_for_event(20).ok();
        }
    }
    client.stop_stream().map_err(|e| werr("Stop", e))?;
    Ok(outcome)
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
