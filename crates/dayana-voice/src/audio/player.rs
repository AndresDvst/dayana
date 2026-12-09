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
    /// Ahora no cabe ninguna trama (`max_frames == 0`): esperar al evento, sin escribir nada.
    Wait,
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
        if max_frames == 0 {
            return Next::Wait;
        }
        let bytes = (max_frames.saturating_mul(self.frame_bytes)).min(left);
        let chunk = &self.pcm[self.pos..self.pos + bytes];
        self.pos += bytes;
        Next::Data(chunk)
    }
}

/// Valida los argumentos del reproductor: PCM de tramas i16 enteras y `rate > 0`.
pub fn validate_player_args(pcm_len: usize, sample_rate: u32) -> io::Result<()> {
    if sample_rate == 0 || !pcm_len.is_multiple_of(2) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "el PCM debe ser i16 (longitud par) y la tasa mayor que 0",
        ));
    }
    Ok(())
}

/// Corre la reproducción solo si no hay parada pedida: con la señal puesta, `open` (que abre el
/// dispositivo) no se llama nunca.
pub fn run_play(
    pcm: &[u8],
    frame_bytes: usize,
    stop: &AtomicBool,
    open: impl FnOnce(&mut PcmCursor<'_>) -> io::Result<PlayOutcome>,
) -> io::Result<PlayOutcome> {
    let mut cursor = PcmCursor::new(pcm, frame_bytes)?;
    if stop.load(Ordering::SeqCst) {
        return Ok(PlayOutcome::Stopped);
    }
    open(&mut cursor)
}

/// Máscara del mono: wasapi 0.26 con `None` pone 0x1 (FRONT_LEFT) y solo suena el auricular izquierdo.
#[cfg(any(windows, test))]
pub(crate) fn mono_player_mask() -> u32 {
    0x4 // SPEAKER_FRONT_CENTER = KSAUDIO_SPEAKER_MONO
}

/// Formato que se pide a WASAPI: i16 mono a `sample_rate` Hz.
#[cfg(windows)]
fn player_format(sample_rate: u32) -> wasapi::WaveFormat {
    wasapi::WaveFormat::new(
        16,
        16,
        &wasapi::SampleType::Int,
        sample_rate as usize,
        1,
        Some(mono_player_mask()),
    )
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
    /// `play` solo vale una vez: la señal de parada es permanente.
    played: AtomicBool,
}

#[cfg(windows)]
impl WasapiPlayer {
    /// `pcm`: i16 little-endian mono a `sample_rate` Hz. Sin validar: `play` falla con
    /// `InvalidInput` si el PCM es impar.
    // shortcut: `new` no valida para no tocar capture.rs/speaker_win.rs (T3), migrar a `try_new`.
    #[must_use]
    pub fn new(pcm: Vec<u8>, sample_rate: u32) -> WasapiPlayer {
        WasapiPlayer {
            pcm,
            sample_rate,
            stop: AtomicBool::new(false),
            played: AtomicBool::new(false),
        }
    }

    /// Como `new`, pero valida (PCM impar y `rate == 0` son `InvalidInput`).
    pub fn try_new(pcm: Vec<u8>, sample_rate: u32) -> io::Result<WasapiPlayer> {
        validate_player_args(pcm.len(), sample_rate)?;
        Ok(WasapiPlayer::new(pcm, sample_rate))
    }

    /// Reproduce hasta el final o hasta `stop`. Bloquea al que llama (W-09b lo lleva a un hilo).
    /// Error claro, nunca un pánico, si no hay salida de audio.
    pub fn play(&self) -> io::Result<PlayOutcome> {
        // Primero validar: un fallo de validación se repite igual y no gasta el único uso.
        validate_player_args(self.pcm.len(), self.sample_rate)?;
        if self.played.swap(true, Ordering::SeqCst) {
            return Err(io::Error::other(
                "WasapiPlayer::play solo se puede llamar una vez",
            ));
        }
        // Con la parada ya puesta, `run_play` ni abre el dispositivo.
        run_play(&self.pcm, FRAME_BYTES, &self.stop, |cursor| {
            let _com = super::ComGuard::init()?;
            play_stream(cursor, self.sample_rate, &self.stop)
        })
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

    use wasapi::{DeviceEnumerator, Direction, StreamMode};

    use super::{NO_EVENT_LIMIT, wasapi_err as werr};

    let device = DeviceEnumerator::new()
        .and_then(|e| e.get_default_device(&Direction::Render))
        .map_err(|e| werr("salida de audio por defecto", e))?;
    let mut client = device
        .get_iaudioclient()
        .map_err(|e| werr("IAudioClient", e))?;
    let format = player_format(sample_rate);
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
            Next::Wait => Ok(None),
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

    // --- NUEVAS de D2-T2 (#86) ---

    // NUEVA: con espacio 0 no se escribe un trozo vacío: se espera.
    #[test]
    fn sin_espacio_espera_y_no_da_datos_vacios() {
        let p = pcm(4);
        let stop = AtomicBool::new(false);
        let mut c = PcmCursor::new(&p, 2).unwrap();
        assert_eq!(c.next_chunk(0, &stop), Next::Wait);
        // Esperar no consume nada: luego sale todo.
        assert_eq!(data(c.next_chunk(100, &stop)), p.as_slice());
    }

    // NUEVA: PCM impar o tasa 0 se rechazan al construir.
    #[test]
    fn rechaza_pcm_impar_y_tasa_cero() {
        let kind = |r: io::Result<()>| r.err().map(|e| e.kind());
        assert_eq!(
            kind(validate_player_args(3, 22_050)),
            Some(io::ErrorKind::InvalidInput)
        );
        assert_eq!(
            kind(validate_player_args(4, 0)),
            Some(io::ErrorKind::InvalidInput)
        );
        assert!(validate_player_args(4, 22_050).is_ok());
        assert!(validate_player_args(0, 22_050).is_ok());
    }

    // NUEVA: con la parada puesta, NO se abre el dispositivo (el cierre `open` no se llama).
    #[test]
    fn parar_antes_de_reproducir_no_abre_el_dispositivo() {
        let p = pcm(10);
        let stop = AtomicBool::new(true);
        let abierto = AtomicBool::new(false);
        let r = run_play(&p, 2, &stop, |_| {
            abierto.store(true, Ordering::SeqCst);
            Ok(PlayOutcome::Finished)
        });
        assert_eq!(r.unwrap(), PlayOutcome::Stopped);
        assert!(!abierto.load(Ordering::SeqCst), "se abrió el dispositivo");
    }

    // NUEVA: sin parada, `open` sí corre y su resultado sale tal cual.
    #[test]
    fn sin_parada_se_abre_y_se_devuelve_su_resultado() {
        let p = pcm(10);
        let stop = AtomicBool::new(false);
        let r = run_play(&p, 2, &stop, |_| Ok(PlayOutcome::Finished));
        assert_eq!(r.unwrap(), PlayOutcome::Finished);
    }

    // NUEVA (D2-T14): el mono del reproductor va al CENTRO (0x4 = SPEAKER_FRONT_CENTER =
    // KSAUDIO_SPEAKER_MONO), que el mezclador de Windows reparte a los dos lados. Con 0x1
    // (FRONT_LEFT, el valor por defecto de wasapi para 1 canal) suena solo por el izquierdo.
    #[test]
    fn la_mascara_mono_es_centro_y_no_izquierda() {
        assert_eq!(
            mono_player_mask(),
            0x4,
            "0x1 = FRONT_LEFT: solo el izquierdo"
        );
    }

    // --- Wine (sin audio real) ---

    // NUEVA (D2-T14): el formato que se manda a WASAPI lleva la máscara central (sin abrir dispositivo).
    #[cfg(windows)]
    #[test]
    fn el_formato_del_reproductor_es_mono_i16_con_mascara_central() {
        let f = player_format(22_050);
        assert_eq!(f.get_nchannels(), 1);
        assert_eq!(f.get_bitspersample(), 16);
        assert_eq!(f.get_samplespersec(), 22_050);
        assert_eq!(f.get_dwchannelmask(), 0x4);
    }

    // NUEVA: `try_new` rechaza lo mismo que la función pura.
    #[cfg(windows)]
    #[test]
    fn try_new_rechaza_pcm_impar_y_tasa_cero() {
        assert_eq!(
            WasapiPlayer::try_new(vec![0; 3], 22_050)
                .err()
                .map(|e| e.kind()),
            Some(io::ErrorKind::InvalidInput)
        );
        assert_eq!(
            WasapiPlayer::try_new(vec![0; 4], 0).err().map(|e| e.kind()),
            Some(io::ErrorKind::InvalidInput)
        );
    }

    // NUEVA: `play` solo se puede llamar una vez; la segunda es un error claro (con `stop` puesto
    // la primera no abre el dispositivo, así que la prueba no depende del audio de Wine).
    #[cfg(windows)]
    #[test]
    fn play_dos_veces_es_un_error_claro() {
        let p = WasapiPlayer::new(pcm(100), 22_050);
        p.stop();
        assert_eq!(p.play().unwrap(), PlayOutcome::Stopped);
        let e = p.play().expect_err("la segunda reproducción debe fallar");
        assert!(!e.to_string().is_empty());
    }

    // NUEVA: PCM impar o tasa 0 en `play` es `InvalidInput`, y repetible (no consume el uso).
    #[cfg(windows)]
    #[test]
    fn play_con_argumentos_invalidos_es_invalid_input_siempre() {
        let odd = WasapiPlayer::new(vec![0; 3], 22_050);
        for _ in 0..2 {
            assert_eq!(odd.play().unwrap_err().kind(), io::ErrorKind::InvalidInput);
        }
        let rate0 = WasapiPlayer::new(vec![0; 4], 0);
        assert_eq!(
            rate0.play().unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );
    }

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
    #[ignore = "PC real: abre el ALTAVOZ y reproduce un tono corto de 300 ms (en estéreo debe oírse por AMBOS lados); la pasa la orquestadora con Andrés delante"]
    fn un_tono_mono_de_300_ms_acaba_y_suena_por_ambos_lados() {
        let rate = 22_050u32;
        let frames = usize::try_from(rate * 3 / 10).unwrap();
        let pcm: Vec<u8> = (0..frames)
            .flat_map(|n| {
                let t = n as f32 / rate as f32;
                // Amplitud moderada (~25 %) para no sobresaltar.
                let s = ((t * 440.0 * std::f32::consts::TAU).sin() * 8_000.0) as i16;
                s.to_le_bytes()
            })
            .collect();
        assert_eq!(
            WasapiPlayer::new(pcm, rate).play().unwrap(),
            PlayOutcome::Finished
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
