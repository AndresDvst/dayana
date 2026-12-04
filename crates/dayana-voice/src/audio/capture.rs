//! Captura: la cola entre el hilo de WASAPI (productor) y quien lee (`Source` de W-09b).
//!
//! Formato pedido a WASAPI (con `AUTOCONVERTPCM`, sin remuestreo propio): f32 mono a 16 kHz, en
//! bytes little-endian, igual que `pw-record` en Linux.
//!
//! ESQUELETO (RED): `CaptureBuffer` es `todo!()` y `WasapiSource::open` devuelve un error.

use std::io;
use std::time::Duration;

/// Frecuencia que se pide a WASAPI.
pub const CAPTURE_RATE: u32 = 16_000;
/// Bytes de una muestra f32.
pub const SAMPLE_BYTES: usize = 4;

/// Cola acotada de muestras f32 (bytes LE) con espera sin girar. Contrato igual al de `Source`:
/// - vacía: `wait_readable` espera hasta `timeout` y da `Ok(false)`;
/// - con datos: `Ok(true)` al momento y el siguiente `read` avanza sin `WouldBlock`;
/// - `finish`: `Ok(true)` y `read` da 0 (EOF) cuando no queda nada;
/// - `fail`: el error sale por `read` y `wait_readable` (pegajoso) cuando ya no quedan datos.
///
/// `read` sin datos, sin EOF y sin error da `WouldBlock`: quien lee espera antes con `wait_readable`.
/// Llena, descarta lo más viejo en muestras enteras (el flujo no se desalinea) y lo cuenta.
pub struct CaptureBuffer {
    _private: (),
}

impl CaptureBuffer {
    /// Cola con espacio para `capacity_samples` muestras.
    #[must_use]
    pub fn new(_capacity_samples: usize) -> CaptureBuffer {
        todo!("W-09a 2b GREEN")
    }

    /// Añade muestras al final (como bytes LE) y despierta a quien espera. Si no caben, descarta las más viejas.
    pub fn push(&self, _samples: &[f32]) {
        todo!("W-09a 2b GREEN")
    }

    /// El productor terminó: tras vaciarse, `read` da 0.
    pub fn finish(&self) {
        todo!("W-09a 2b GREEN")
    }

    /// El productor falló: tras vaciarse, `read` y `wait_readable` devuelven este error, siempre.
    pub fn fail(&self, _error: io::Error) {
        todo!("W-09a 2b GREEN")
    }

    /// Muestras descartadas por cola llena desde el principio.
    #[must_use]
    pub fn dropped_samples(&self) -> u64 {
        todo!("W-09a 2b GREEN")
    }

    /// Copia hasta `out.len()` bytes. `WouldBlock` si no hay nada, ni EOF ni error.
    pub fn read(&self, _out: &mut [u8]) -> io::Result<usize> {
        todo!("W-09a 2b GREEN")
    }

    /// Espera hasta `timeout` a que haya datos, EOF o error.
    pub fn wait_readable(&self, _timeout: Duration) -> io::Result<bool> {
        todo!("W-09a 2b GREEN")
    }
}

/// Fuente WASAPI: abre el micrófono por defecto en un hilo propio (COM en MTA) que alimenta la cola.
/// `Drop` pide parar y espera al hilo (`join`). `impl Source` va en W-09b.
#[cfg(windows)]
pub struct WasapiSource {
    buffer: std::sync::Arc<CaptureBuffer>,
}

#[cfg(windows)]
impl WasapiSource {
    /// Abre el micrófono por defecto. Error claro (nunca un pánico) si no hay dispositivo o audio.
    pub fn open() -> io::Result<WasapiSource> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "WasapiSource: esqueleto sin implementar",
        ))
    }

    /// Igual que `Source::wait_readable`.
    pub fn wait_readable(&mut self, timeout: Duration) -> io::Result<bool> {
        self.buffer.wait_readable(timeout)
    }
}

#[cfg(windows)]
impl io::Read for WasapiSource {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        self.buffer.read(out)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::thread;
    use std::time::Instant;

    use super::*;

    fn le(samples: &[f32]) -> Vec<u8> {
        samples.iter().flat_map(|s| s.to_le_bytes()).collect()
    }

    fn drain(b: &CaptureBuffer) -> Vec<u8> {
        let mut out = vec![0u8; 1024];
        let n = b.read(&mut out).unwrap();
        out.truncate(n);
        out
    }

    // --- Anti giro ---

    #[test]
    fn vacia_espera_el_plazo_y_da_false() {
        let b = CaptureBuffer::new(16);
        let t = Instant::now();
        assert!(!b.wait_readable(Duration::from_millis(50)).unwrap());
        let e = t.elapsed();
        assert!(
            e >= Duration::from_millis(50),
            "no vuelve antes del plazo: {e:?}"
        );
        assert!(e < Duration::from_secs(2), "{e:?}");
    }

    #[test]
    fn con_datos_da_true_al_momento_y_el_read_avanza() {
        let b = CaptureBuffer::new(16);
        b.push(&[1.0, 2.0]);
        let t = Instant::now();
        assert!(b.wait_readable(Duration::from_secs(5)).unwrap());
        assert!(
            t.elapsed() < Duration::from_millis(500),
            "{:?}",
            t.elapsed()
        );
        // Esperar no consume.
        assert!(b.wait_readable(Duration::from_secs(5)).unwrap());
        assert_eq!(drain(&b), le(&[1.0, 2.0]));
    }

    #[test]
    fn sin_datos_el_read_no_bloquea_da_would_block() {
        let b = CaptureBuffer::new(16);
        assert_eq!(
            b.read(&mut [0u8; 8]).unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        b.push(&[1.0]);
        drain(&b);
        assert_eq!(
            b.read(&mut [0u8; 8]).unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
    }

    #[test]
    fn lectura_parcial_conserva_el_resto() {
        let b = CaptureBuffer::new(16);
        b.push(&[1.0, 2.0]);
        let mut small = [0u8; 6];
        assert_eq!(b.read(&mut small).unwrap(), 6);
        assert_eq!(small.as_slice(), &le(&[1.0, 2.0])[..6]);
        assert_eq!(drain(&b), le(&[1.0, 2.0])[6..]);
    }

    #[test]
    fn el_productor_despierta_al_que_espera_sin_agotar_el_plazo() {
        let b = Arc::new(CaptureBuffer::new(16));
        let p = Arc::clone(&b);
        let t = Instant::now();
        let h = thread::spawn(move || {
            thread::sleep(Duration::from_millis(100));
            p.push(&[0.5]);
        });
        assert!(b.wait_readable(Duration::from_secs(10)).unwrap());
        let e = t.elapsed();
        assert!(e >= Duration::from_millis(80), "{e:?}");
        assert!(
            e < Duration::from_secs(5),
            "se despierta con el aviso: {e:?}"
        );
        h.join().unwrap();
    }

    // --- EOF y error ---

    #[test]
    fn eof_da_true_y_read_da_cero() {
        let b = CaptureBuffer::new(16);
        b.finish();
        assert!(b.wait_readable(Duration::from_secs(5)).unwrap());
        assert_eq!(b.read(&mut [0u8; 8]).unwrap(), 0);
        // Pegajoso: sigue siendo EOF.
        assert!(b.wait_readable(Duration::from_millis(10)).unwrap());
        assert_eq!(b.read(&mut [0u8; 8]).unwrap(), 0);
    }

    #[test]
    fn eof_entrega_antes_lo_que_quedaba() {
        let b = CaptureBuffer::new(16);
        b.push(&[3.0]);
        b.finish();
        assert_eq!(drain(&b), le(&[3.0]));
        assert_eq!(b.read(&mut [0u8; 8]).unwrap(), 0);
    }

    #[test]
    fn el_error_del_productor_sale_y_nunca_es_exito() {
        let b = CaptureBuffer::new(16);
        b.fail(io::Error::new(
            io::ErrorKind::BrokenPipe,
            "micrófono desconectado",
        ));
        let e = b.wait_readable(Duration::from_secs(5)).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::BrokenPipe);
        assert!(e.to_string().contains("micrófono desconectado"), "{e}");
        // Pegajoso: ni un segundo `read` ni otra espera lo convierten en éxito.
        assert_eq!(
            b.read(&mut [0u8; 8]).unwrap_err().kind(),
            io::ErrorKind::BrokenPipe
        );
        assert_eq!(
            b.read(&mut [0u8; 8]).unwrap_err().kind(),
            io::ErrorKind::BrokenPipe
        );
        assert!(b.wait_readable(Duration::from_millis(10)).is_err());
    }

    #[test]
    fn el_error_llega_despues_de_los_datos_ya_capturados() {
        let b = CaptureBuffer::new(16);
        b.push(&[1.0]);
        b.fail(io::Error::other("fallo"));
        assert!(b.wait_readable(Duration::from_secs(5)).unwrap());
        assert_eq!(drain(&b), le(&[1.0]));
        assert!(b.read(&mut [0u8; 8]).is_err());
        assert!(b.wait_readable(Duration::from_millis(10)).is_err());
    }

    // --- Cola llena ---

    #[test]
    fn llena_descarta_lo_mas_viejo_y_lo_cuenta() {
        let b = CaptureBuffer::new(4);
        b.push(&[1.0, 2.0, 3.0]);
        b.push(&[4.0, 5.0, 6.0]);
        assert_eq!(b.dropped_samples(), 2);
        assert_eq!(drain(&b), le(&[3.0, 4.0, 5.0, 6.0]));
    }

    #[test]
    fn un_bloque_mayor_que_la_cola_deja_solo_el_final() {
        let b = CaptureBuffer::new(4);
        b.push(&[1.0, 2.0, 3.0, 4.0, 5.0, 6.0]);
        assert_eq!(b.dropped_samples(), 2);
        assert_eq!(drain(&b), le(&[3.0, 4.0, 5.0, 6.0]));
    }

    #[test]
    fn descartar_no_desalinea_el_flujo_tras_una_lectura_parcial() {
        let b = CaptureBuffer::new(3);
        b.push(&[1.0, 2.0, 3.0]);
        // El lector se lleva 2 bytes de la primera muestra; luego la cola se llena.
        assert_eq!(b.read(&mut [0u8; 2]).unwrap(), 2);
        b.push(&[4.0, 5.0]);
        // Se tiran muestras enteras del frente: lo que queda sigue en fase con el flujo original.
        assert_eq!(drain(&b), le(&[3.0, 4.0, 5.0])[2..]);
    }

    // --- Wine (sin audio real) ---

    #[cfg(windows)]
    #[test]
    fn la_fuente_cumple_read_y_send() {
        fn needs<T: io::Read + Send>() {}
        needs::<WasapiSource>();
    }

    #[cfg(windows)]
    #[test]
    fn abrir_sin_audio_da_un_error_claro_y_no_un_panico() {
        match WasapiSource::open() {
            Ok(mut s) => {
                // Con un dispositivo (o el de Wine), cerrarla es limpio.
                s.wait_readable(Duration::from_millis(50)).ok();
                drop(s);
            }
            Err(e) => assert!(!e.to_string().is_empty()),
        }
    }

    // --- PC real (sin elevar; abre el micrófono 1 s, no reproduce nada) ---

    #[cfg(windows)]
    #[test]
    #[ignore = "PC real: abre el micrófono por defecto 1 s"]
    fn la_captura_real_da_muestras_f32_mono_a_16k_y_drop_la_cierra() {
        use std::io::Read;
        let mut s = WasapiSource::open().unwrap();
        let start = Instant::now();
        let mut bytes = Vec::new();
        let mut buf = [0u8; 4096];
        while start.elapsed() < Duration::from_secs(1) {
            if s.wait_readable(Duration::from_millis(100)).unwrap() {
                let n = s.read(&mut buf).unwrap();
                assert_ne!(n, 0, "EOF inesperado");
                bytes.extend_from_slice(&buf[..n]);
            }
        }
        assert_eq!(bytes.len() % SAMPLE_BYTES, 0, "muestras enteras");
        // 1 s a 16 kHz mono f32 son unos 64 000 bytes; margen amplio por el arranque del motor.
        let expected = CAPTURE_RATE as usize * SAMPLE_BYTES;
        assert!(
            (expected / 2..=expected * 2).contains(&bytes.len()),
            "{} bytes en 1 s",
            bytes.len()
        );
        assert!(
            bytes
                .as_chunks::<SAMPLE_BYTES>()
                .0
                .iter()
                .all(|c| f32::from_le_bytes(*c).abs() <= 1.0),
            "f32 normalizado"
        );
        let t = Instant::now();
        drop(s);
        assert!(
            t.elapsed() < Duration::from_secs(2),
            "Drop cierra y espera al hilo"
        );
    }
}
