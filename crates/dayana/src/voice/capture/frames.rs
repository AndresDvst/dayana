//! Lector de tramas: bytes f32 little-endian a tramas de `FRAME_SAMPLES` muestras.

use std::io::{self, Read};

use super::FRAME_BYTES;

/// Resultado de una lectura del [`FrameReader`].
#[derive(Debug, PartialEq)]
pub enum Next {
    /// Una trama completa de `FRAME_SAMPLES` muestras.
    Frame(Vec<f32>),
    /// Aún no hay una trama entera (lectura parcial, `WouldBlock` o `Interrupted`): volver a probar.
    Pending,
    /// Fin del flujo. Un resto incompleto se descarta: el flujo está muerto.
    Eof,
}

/// Convierte bytes f32 LE en tramas. Hace UNA lectura por llamada y nunca pide más de lo que falta
/// para completar la trama, así que un resto parcial se conserva hasta que llegue lo demás.
pub struct FrameReader<R> {
    pub(crate) inner: R,
    buf: Vec<u8>,
}

impl<R: Read> FrameReader<R> {
    #[must_use]
    pub fn new(inner: R) -> FrameReader<R> {
        FrameReader {
            inner,
            buf: Vec::with_capacity(FRAME_BYTES),
        }
    }

    /// Bytes de una trama a medias que se conservan.
    #[cfg(test)]
    #[must_use]
    fn buffered(&self) -> usize {
        self.buf.len()
    }

    /// Una lectura y, si completa una trama, la devuelve. Los errores de E/S (salvo `WouldBlock` e
    /// `Interrupted`, que dan `Pending`) se propagan.
    pub(crate) fn next_frame(&mut self) -> io::Result<Next> {
        let have = self.buf.len();
        self.buf.resize(FRAME_BYTES, 0);
        let read = self.inner.read(&mut self.buf[have..]);
        match read {
            Ok(0) => {
                self.buf.clear();
                Ok(Next::Eof)
            }
            Ok(n) if have + n == FRAME_BYTES => {
                let frame = self
                    .buf
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .map(|b| f32::from_le_bytes(*b))
                    .collect();
                self.buf.clear();
                Ok(Next::Frame(frame))
            }
            Ok(n) => {
                self.buf.truncate(have + n);
                Ok(Next::Pending)
            }
            Err(e) => {
                self.buf.truncate(have);
                match e.kind() {
                    io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted => Ok(Next::Pending),
                    _ => Err(e),
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dayana_voice::wake::FRAME_SAMPLES;
    use std::io::Cursor;

    fn bytes(samples: impl IntoIterator<Item = f32>) -> Vec<u8> {
        samples.into_iter().flat_map(f32::to_le_bytes).collect()
    }

    /// Entrega como mucho `chunk` bytes por lectura.
    struct Chunked<R>(R, usize);
    impl<R: Read> Read for Chunked<R> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let n = buf.len().min(self.1);
            self.0.read(&mut buf[..n])
        }
    }

    fn frame_of(v: f32) -> Vec<f32> {
        vec![v; FRAME_SAMPLES]
    }

    #[test]
    fn frame_bytes_son_2048() {
        assert_eq!(FRAME_BYTES, 2048);
    }

    #[test]
    fn bytes_f32_le_dan_tramas_de_512_y_luego_eof() {
        let data = bytes(frame_of(0.25).into_iter().chain(frame_of(-0.5)));
        let mut r = FrameReader::new(Cursor::new(data));
        assert_eq!(r.next_frame().unwrap(), Next::Frame(frame_of(0.25)));
        assert_eq!(r.next_frame().unwrap(), Next::Frame(frame_of(-0.5)));
        assert_eq!(r.next_frame().unwrap(), Next::Eof);
    }

    #[test]
    fn el_valor_se_decodifica_little_endian() {
        let mut data = bytes(frame_of(0.0));
        data[..4].copy_from_slice(&1.5f32.to_le_bytes());
        let mut r = FrameReader::new(Cursor::new(data));
        let Next::Frame(f) = r.next_frame().unwrap() else {
            panic!("debía dar trama")
        };
        assert_eq!((f[0], f[1], f.len()), (1.5, 0.0, FRAME_SAMPLES));
    }

    #[test]
    fn un_resto_incompleto_no_da_trama_y_acaba_en_eof() {
        // 511 muestras + 3 bytes: nunca llega a una trama.
        let mut data = bytes(std::iter::repeat_n(0.1, FRAME_SAMPLES - 1));
        data.extend_from_slice(&[1, 2, 3]);
        let mut r = FrameReader::new(Cursor::new(data));
        let mut frames = 0;
        loop {
            match r.next_frame().unwrap() {
                Next::Frame(_) => frames += 1,
                Next::Pending => {}
                Next::Eof => break,
            }
        }
        assert_eq!(frames, 0);
    }

    #[test]
    fn un_resto_parcial_se_conserva_y_se_completa_cuando_llega_lo_demas() {
        let data = bytes(frame_of(0.75));
        let mut r = FrameReader::new(Chunked(Cursor::new(data), 1000));
        assert_eq!(r.next_frame().unwrap(), Next::Pending);
        assert_eq!(r.buffered(), 1000);
        assert_eq!(r.next_frame().unwrap(), Next::Pending);
        assert_eq!(r.buffered(), 2000);
        assert_eq!(r.next_frame().unwrap(), Next::Frame(frame_of(0.75)));
        assert_eq!(r.buffered(), 0);
    }

    #[test]
    fn no_lee_mas_de_lo_que_falta_para_la_trama() {
        // 1,5 tramas de golpe: la 2.ª mitad se queda en el origen, no en el búfer del lector.
        let mut src = Cursor::new(bytes(std::iter::repeat_n(0.5, FRAME_SAMPLES * 3 / 2)));
        let mut r = FrameReader::new(&mut src);
        assert!(matches!(r.next_frame().unwrap(), Next::Frame(_)));
        assert_eq!(r.buffered(), 0);
        assert_eq!(src.position(), FRAME_BYTES as u64);
    }

    #[test]
    fn wouldblock_e_interrupted_son_pending_y_otro_error_se_propaga() {
        struct Fails(io::ErrorKind);
        impl Read for Fails {
            fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
                Err(self.0.into())
            }
        }
        for kind in [io::ErrorKind::WouldBlock, io::ErrorKind::Interrupted] {
            let mut r = FrameReader::new(Fails(kind));
            assert_eq!(r.next_frame().unwrap(), Next::Pending, "{kind:?}");
        }
        let mut r = FrameReader::new(Fails(io::ErrorKind::BrokenPipe));
        assert_eq!(
            r.next_frame().unwrap_err().kind(),
            io::ErrorKind::BrokenPipe
        );
    }

    #[test]
    fn tras_un_resto_parcial_y_wouldblock_se_conserva_lo_leido() {
        /// Devuelve los resultados programados, en orden.
        struct Script(std::collections::VecDeque<io::Result<Vec<u8>>>);
        impl Read for Script {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                let chunk = self.0.pop_front().unwrap_or(Ok(Vec::new()))?;
                buf[..chunk.len()].copy_from_slice(&chunk);
                Ok(chunk.len())
            }
        }
        let data = bytes(frame_of(0.5));
        let mut r = FrameReader::new(Script(
            [
                Ok(data[..1000].to_vec()),
                Err(io::ErrorKind::WouldBlock.into()),
                Ok(data[1000..].to_vec()),
            ]
            .into(),
        ));
        assert_eq!(r.next_frame().unwrap(), Next::Pending);
        assert_eq!(r.next_frame().unwrap(), Next::Pending);
        assert_eq!(
            r.buffered(),
            1000,
            "el WouldBlock no debe dejar ceros en el búfer"
        );
        assert_eq!(r.next_frame().unwrap(), Next::Frame(frame_of(0.5)));
    }
}
