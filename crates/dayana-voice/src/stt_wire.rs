//! Protocolo entre el demonio y `dayana-stt` (F3.2, ADR-21). Puro: lo comparten los dos lados.
//!
//! Tras cargar el modelo, el ayudante escribe un byte `READY`. Después, por cada petición:
//! - petición: `u32` LE con el número de muestras + las muestras `f32` LE;
//! - respuesta: estado `u8` + `no_speech` `f32` LE + longitud `u32` LE + texto UTF-8.

use std::io::{Read, Write};

/// Byte de «listo» que el ayudante escribe una vez cargado el modelo.
pub const READY: u8 = 0x01;
/// 30 s a 16 kHz.
pub const MAX_SAMPLES: usize = 480_000;
pub const MAX_TEXT_BYTES: usize = 4096;
/// Bytes de la cabecera de una respuesta: estado `u8` + `no_speech` `f32` + longitud `u32`.
pub const RESPONSE_HEADER: usize = 9;
/// Código de salida de `dayana-stt` con argumentos o modelo inválidos, o con la carga fallida.
pub const EXIT_SETUP: u8 = 2;
/// Código de salida de `dayana-stt` con una petición inválida o cortada, o con stdout roto.
pub const EXIT_PROTOCOL: u8 = 1;

/// Errores del protocolo. Los mensajes nunca llevan texto transcrito.
#[derive(Debug, thiserror::Error)]
pub enum WireError {
    /// Fin de flujo justo antes de un mensaje. En `read_request` (ayudante) es el cierre normal; en
    /// `read_response` (demonio) significa que el ayudante murió y es un fallo.
    #[error("fin del flujo")]
    Eof,
    /// El flujo acabó a mitad de un mensaje: no se puede resincronizar.
    #[error("mensaje cortado a medias")]
    Truncated,
    /// Más muestras o más texto de lo permitido.
    #[error("mensaje fuera de los límites del protocolo")]
    OutOfLimits,
    #[error("el texto no es UTF-8 válido")]
    InvalidUtf8,
    /// Byte de estado distinto de 0 y 1.
    #[error("byte de estado desconocido")]
    InvalidStatus,
    /// `no_speech` fuera de [0, 1] (o NaN), o un `Status::Error` que trae texto.
    #[error("respuesta inválida: no_speech fuera de [0, 1] o error con texto")]
    InvalidResponse,
    #[error("error de E/S: {0}")]
    Io(#[source] std::io::Error),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Ok = 0,
    Error = 1,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Response {
    pub status: Status,
    pub no_speech: f32,
    pub text: String,
}

pub fn write_request(w: &mut impl Write, samples: &[f32]) -> Result<(), WireError> {
    if samples.len() > MAX_SAMPLES {
        return Err(WireError::OutOfLimits);
    }
    // Un solo búfer: con un `write` fallido a medias no queda nada escrito antes de validar.
    let mut buf = Vec::with_capacity(4 + 4 * samples.len());
    let n = u32::try_from(samples.len()).map_err(|_| WireError::OutOfLimits)?;
    buf.extend_from_slice(&n.to_le_bytes());
    for s in samples {
        buf.extend_from_slice(&s.to_le_bytes());
    }
    w.write_all(&buf).map_err(WireError::Io)
}

pub fn read_request(r: &mut impl Read) -> Result<Vec<f32>, WireError> {
    let mut header = [0u8; 4];
    read_exact(r, &mut header, true)?;
    let n = usize::try_from(u32::from_le_bytes(header)).map_err(|_| WireError::OutOfLimits)?;
    if n > MAX_SAMPLES {
        return Err(WireError::OutOfLimits);
    }
    let mut bytes = vec![0u8; 4 * n];
    read_exact(r, &mut bytes, false)?;
    Ok(bytes
        .as_chunks::<4>()
        .0
        .iter()
        .map(|c| f32::from_le_bytes(*c))
        .collect())
}

/// Lo que ningún lado debe aceptar, valga el formato o no.
fn validate(resp: &Response) -> Result<(), WireError> {
    // `contains` es falso con NaN.
    let in_range = (0.0..=1.0).contains(&resp.no_speech);
    if in_range && (resp.status == Status::Ok || resp.text.is_empty()) {
        Ok(())
    } else {
        Err(WireError::InvalidResponse)
    }
}

pub fn write_response(w: &mut impl Write, resp: &Response) -> Result<(), WireError> {
    validate(resp)?;
    let text = resp.text.as_bytes();
    if text.len() > MAX_TEXT_BYTES {
        return Err(WireError::OutOfLimits);
    }
    let mut buf = Vec::with_capacity(9 + text.len());
    buf.push(resp.status as u8);
    buf.extend_from_slice(&resp.no_speech.to_le_bytes());
    let len = u32::try_from(text.len()).map_err(|_| WireError::OutOfLimits)?;
    buf.extend_from_slice(&len.to_le_bytes());
    buf.extend_from_slice(text);
    w.write_all(&buf).map_err(WireError::Io)
}

/// Valida el estado y la longitud de la cabecera de una respuesta y da los bytes de texto que
/// siguen. Va antes de reservar memoria: el demonio lee la cabecera, llama a esto y luego el texto.
pub fn response_text_len(header: &[u8; RESPONSE_HEADER]) -> Result<usize, WireError> {
    let [status, _, _, _, _, l0, l1, l2, l3] = *header;
    if status > 1 {
        return Err(WireError::InvalidStatus);
    }
    let len = usize::try_from(u32::from_le_bytes([l0, l1, l2, l3]))
        .map_err(|_| WireError::OutOfLimits)?;
    if len > MAX_TEXT_BYTES {
        return Err(WireError::OutOfLimits);
    }
    Ok(len)
}

pub fn read_response(r: &mut impl Read) -> Result<Response, WireError> {
    let mut status = [0u8; 1];
    read_exact(r, &mut status, true)?;
    let status = match status[0] {
        0 => Status::Ok,
        1 => Status::Error,
        _ => return Err(WireError::InvalidStatus),
    };
    let mut head = [0u8; 8];
    read_exact(r, &mut head, false)?;
    let [a, b, c, d, l0, l1, l2, l3] = head;
    let no_speech = f32::from_le_bytes([a, b, c, d]);
    let len = usize::try_from(u32::from_le_bytes([l0, l1, l2, l3]))
        .map_err(|_| WireError::OutOfLimits)?;
    if len > MAX_TEXT_BYTES {
        return Err(WireError::OutOfLimits);
    }
    let mut text = vec![0u8; len];
    read_exact(r, &mut text, false)?;
    let text = String::from_utf8(text).map_err(|_| WireError::InvalidUtf8)?;
    let resp = Response {
        status,
        no_speech,
        text,
    };
    validate(&resp)?;
    Ok(resp)
}

/// Como `read_exact`, pero distingue el EOF antes del primer byte (`Eof`, solo si `at_message_start`)
/// de un mensaje cortado (`Truncated`).
fn read_exact(r: &mut impl Read, buf: &mut [u8], at_message_start: bool) -> Result<(), WireError> {
    let mut filled = 0;
    while filled < buf.len() {
        match r.read(&mut buf[filled..]) {
            Ok(0) if filled == 0 && at_message_start => return Err(WireError::Eof),
            Ok(0) => return Err(WireError::Truncated),
            Ok(n) => filled += n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(WireError::Io(e)),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn resp(text: &str) -> Response {
        Response {
            status: Status::Ok,
            no_speech: 0.25,
            text: text.to_string(),
        }
    }

    fn response_bytes(status: u8, len: u32, text: &[u8]) -> Vec<u8> {
        let mut v = vec![status];
        v.extend_from_slice(&0.5f32.to_le_bytes());
        v.extend_from_slice(&len.to_le_bytes());
        v.extend_from_slice(text);
        v
    }

    struct FailWriter;
    impl Write for FailWriter {
        fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
            Err(std::io::Error::other("tubería rota"))
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn request_roundtrip() {
        let samples = vec![0.0, 1.5, -0.25, f32::MAX];
        let mut buf = Vec::new();
        write_request(&mut buf, &samples).unwrap();
        // 4 bytes de cabecera + 4 por muestra, little endian
        assert_eq!(buf.len(), 4 + 4 * samples.len());
        assert_eq!(buf[..4], 4u32.to_le_bytes());
        // GREEN: el índice decía 8..12 (la 2.ª muestra, 1.5); -0.25 es la 3.ª, en 12..16
        assert_eq!(buf[12..16], (-0.25f32).to_le_bytes());
        assert_eq!(read_request(&mut buf.as_slice()).unwrap(), samples);
    }

    #[test]
    fn request_roundtrip_zero_samples() {
        let mut buf = Vec::new();
        write_request(&mut buf, &[]).unwrap();
        assert_eq!(buf, 0u32.to_le_bytes());
        assert!(read_request(&mut buf.as_slice()).unwrap().is_empty());
    }

    #[test]
    fn request_limit_is_inclusive() {
        let ok = vec![0.0f32; MAX_SAMPLES];
        let mut buf = Vec::new();
        write_request(&mut buf, &ok).unwrap();
        assert_eq!(
            read_request(&mut buf.as_slice()).unwrap().len(),
            MAX_SAMPLES
        );

        let too_many = vec![0.0f32; MAX_SAMPLES + 1];
        let mut sink = Vec::new();
        assert!(matches!(
            write_request(&mut sink, &too_many),
            Err(WireError::OutOfLimits)
        ));
        assert!(
            sink.is_empty(),
            "no debe escribir nada si se pasa del límite"
        );
    }

    #[test]
    fn read_request_rejects_oversized_header_without_reading_samples() {
        // Solo la cabecera: si intentara leer las muestras daría Truncated, no OutOfLimits.
        let header = ((MAX_SAMPLES + 1) as u32).to_le_bytes();
        assert!(matches!(
            read_request(&mut header.as_slice()),
            Err(WireError::OutOfLimits)
        ));
        let huge = u32::MAX.to_le_bytes();
        assert!(matches!(
            read_request(&mut huge.as_slice()),
            Err(WireError::OutOfLimits)
        ));
    }

    #[test]
    fn read_request_eof_before_header_is_clean_eof() {
        let empty: &[u8] = &[];
        assert!(matches!(read_request(&mut &*empty), Err(WireError::Eof)));
    }

    #[test]
    fn read_request_cut_message_is_truncated_not_eof() {
        // cabecera incompleta
        assert!(matches!(
            read_request(&mut [1u8, 0].as_slice()),
            Err(WireError::Truncated)
        ));
        // cabecera dice 3 muestras y solo llegan 2 bytes de la primera
        let mut cut = 3u32.to_le_bytes().to_vec();
        cut.extend_from_slice(&[0, 0]);
        assert!(matches!(
            read_request(&mut cut.as_slice()),
            Err(WireError::Truncated)
        ));
        // cabecera completa y ninguna muestra
        let only_header = 3u32.to_le_bytes();
        assert!(matches!(
            read_request(&mut only_header.as_slice()),
            Err(WireError::Truncated)
        ));
    }

    #[test]
    fn write_errors_are_io() {
        assert!(matches!(
            write_request(&mut FailWriter, &[0.0]),
            Err(WireError::Io(_))
        ));
        assert!(matches!(
            write_response(&mut FailWriter, &resp("hola")),
            Err(WireError::Io(_))
        ));
    }

    #[test]
    fn response_roundtrip() {
        for r in [
            resp("hola, ¿qué tal? 🎙 ñ"),
            resp(""),
            Response {
                status: Status::Error,
                no_speech: 1.0,
                text: String::new(),
            },
        ] {
            let mut buf = Vec::new();
            write_response(&mut buf, &r).unwrap();
            assert_eq!(read_response(&mut buf.as_slice()).unwrap(), r);
        }
    }

    #[test]
    fn response_layout_is_status_nospeech_len_text() {
        let mut buf = Vec::new();
        write_response(&mut buf, &resp("ab")).unwrap();
        let mut expected = vec![0u8];
        expected.extend_from_slice(&0.25f32.to_le_bytes());
        expected.extend_from_slice(&2u32.to_le_bytes());
        expected.extend_from_slice(b"ab");
        assert_eq!(buf, expected);
    }

    #[test]
    fn response_text_limit_is_inclusive() {
        let ok = "a".repeat(MAX_TEXT_BYTES);
        let mut buf = Vec::new();
        write_response(&mut buf, &resp(&ok)).unwrap();
        assert_eq!(read_response(&mut buf.as_slice()).unwrap().text, ok);

        let bad = "a".repeat(MAX_TEXT_BYTES + 1);
        let mut sink = Vec::new();
        assert!(matches!(
            write_response(&mut sink, &resp(&bad)),
            Err(WireError::OutOfLimits)
        ));
        assert!(sink.is_empty());
    }

    #[test]
    fn text_limit_counts_bytes_not_chars() {
        // 'ñ' ocupa 2 bytes: 2049 caracteres = 4098 bytes
        let bad = "ñ".repeat(MAX_TEXT_BYTES / 2 + 1);
        assert!(matches!(
            write_response(&mut Vec::new(), &resp(&bad)),
            Err(WireError::OutOfLimits)
        ));
    }

    #[test]
    fn read_response_rejects_oversized_length_without_reading_text() {
        let bytes = response_bytes(0, (MAX_TEXT_BYTES + 1) as u32, b"");
        assert!(matches!(
            read_response(&mut bytes.as_slice()),
            Err(WireError::OutOfLimits)
        ));
    }

    #[test]
    fn read_response_rejects_invalid_utf8() {
        let bytes = response_bytes(0, 2, &[0xff, 0xfe]);
        assert!(matches!(
            read_response(&mut bytes.as_slice()),
            Err(WireError::InvalidUtf8)
        ));
    }

    #[test]
    fn read_response_rejects_unknown_status() {
        let bytes = response_bytes(2, 0, b"");
        assert!(matches!(
            read_response(&mut bytes.as_slice()),
            Err(WireError::InvalidStatus)
        ));
    }

    #[test]
    fn read_response_eof_vs_truncated() {
        let empty: &[u8] = &[];
        assert!(matches!(read_response(&mut &*empty), Err(WireError::Eof)));
        let full = response_bytes(0, 4, b"hola");
        for cut in [1, 3, 5, 9, full.len() - 1] {
            assert!(
                matches!(read_response(&mut &full[..cut]), Err(WireError::Truncated)),
                "corte en {cut}"
            );
        }
    }

    fn response_bytes_with(status: u8, no_speech: f32, text: &[u8]) -> Vec<u8> {
        let mut v = vec![status];
        v.extend_from_slice(&no_speech.to_le_bytes());
        v.extend_from_slice(&(text.len() as u32).to_le_bytes());
        v.extend_from_slice(text);
        v
    }

    const BAD_NO_SPEECH: [f32; 6] = [
        f32::NAN,
        f32::INFINITY,
        f32::NEG_INFINITY,
        -0.01,
        1.01,
        -1.0,
    ];

    #[test]
    fn no_speech_out_of_range_is_rejected_on_both_sides() {
        for x in BAD_NO_SPEECH {
            let r = Response {
                status: Status::Ok,
                no_speech: x,
                text: "hola".into(),
            };
            let mut sink = Vec::new();
            assert!(
                matches!(
                    write_response(&mut sink, &r),
                    Err(WireError::InvalidResponse)
                ),
                "escritura con {x}"
            );
            assert!(sink.is_empty(), "no escribe nada con {x}");
            let bytes = response_bytes_with(0, x, b"hola");
            assert!(
                matches!(
                    read_response(&mut bytes.as_slice()),
                    Err(WireError::InvalidResponse)
                ),
                "lectura con {x}"
            );
        }
    }

    #[test]
    fn no_speech_limits_0_and_1_are_accepted() {
        for x in [0.0, 1.0, -0.0] {
            let bytes = response_bytes_with(0, x, b"");
            assert!(read_response(&mut bytes.as_slice()).is_ok(), "{x}");
        }
    }

    #[test]
    fn error_status_with_text_is_rejected_on_both_sides() {
        let r = Response {
            status: Status::Error,
            no_speech: 1.0,
            text: "x".into(),
        };
        let mut sink = Vec::new();
        assert!(matches!(
            write_response(&mut sink, &r),
            Err(WireError::InvalidResponse)
        ));
        assert!(sink.is_empty());
        let bytes = response_bytes_with(1, 1.0, b"x");
        assert!(matches!(
            read_response(&mut bytes.as_slice()),
            Err(WireError::InvalidResponse)
        ));
    }

    #[test]
    fn wire_error_display_and_source() {
        use std::error::Error;
        let io = WireError::Io(std::io::Error::other("tubería rota"));
        assert!(io.to_string().contains("tubería rota"));
        assert!(io.source().is_some());
        assert!(WireError::Truncated.source().is_none());
        assert_eq!(WireError::Eof.to_string(), "fin del flujo");
    }

    /// Entrega como mucho un byte por llamada.
    struct OneByte<'a>(&'a [u8]);
    impl Read for OneByte<'_> {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let Some((first, rest)) = self.0.split_first() else {
                return Ok(0);
            };
            if buf.is_empty() {
                return Ok(0);
            }
            buf[0] = *first;
            self.0 = rest;
            Ok(1)
        }
    }

    /// Da `Interrupted` en la primera llamada y luego lee normal.
    struct InterruptOnce<'a>(bool, &'a [u8]);
    impl Read for InterruptOnce<'_> {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            if !self.0 {
                self.0 = true;
                return Err(std::io::ErrorKind::Interrupted.into());
            }
            self.1.read(buf)
        }
    }

    /// Entrega sus bytes y luego un error de E/S.
    struct FailAfter<'a>(&'a [u8]);
    impl Read for FailAfter<'_> {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            if self.0.is_empty() {
                return Err(std::io::Error::other("disco roto"));
            }
            self.0.read(buf)
        }
    }

    fn wire_samples() -> (Vec<f32>, Vec<u8>) {
        let samples = vec![0.5, -1.0, 0.25];
        let mut buf = Vec::new();
        write_request(&mut buf, &samples).unwrap();
        (samples, buf)
    }

    fn wire_response() -> (Response, Vec<u8>) {
        let r = resp("hola ñ");
        let mut buf = Vec::new();
        write_response(&mut buf, &r).unwrap();
        (r, buf)
    }

    #[test]
    fn one_byte_reader_roundtrips() {
        let (samples, req) = wire_samples();
        assert_eq!(read_request(&mut OneByte(&req)).unwrap(), samples);
        let (r, bytes) = wire_response();
        assert_eq!(read_response(&mut OneByte(&bytes)).unwrap(), r);
    }

    #[test]
    fn interrupted_read_is_retried() {
        let (samples, req) = wire_samples();
        assert_eq!(
            read_request(&mut InterruptOnce(false, &req)).unwrap(),
            samples
        );
        let (r, bytes) = wire_response();
        assert_eq!(read_response(&mut InterruptOnce(false, &bytes)).unwrap(), r);
    }

    #[test]
    fn io_error_mid_message_is_io_not_truncated() {
        let (_, req) = wire_samples();
        assert!(matches!(
            read_request(&mut FailAfter(&req[..6])),
            Err(WireError::Io(_))
        ));
        let (_, bytes) = wire_response();
        assert!(matches!(
            read_response(&mut FailAfter(&bytes[..3])),
            Err(WireError::Io(_))
        ));
    }

    #[test]
    fn ready_byte_is_0x01() {
        assert_eq!(READY, 0x01);
    }

    #[test]
    fn exit_codes_are_the_ones_dayana_stt_uses() {
        assert_eq!(EXIT_SETUP, 2);
        assert_eq!(EXIT_PROTOCOL, 1);
        assert_ne!(EXIT_SETUP, EXIT_PROTOCOL);
    }

    fn header(status: u8, len: u32) -> [u8; RESPONSE_HEADER] {
        let mut h = [0u8; RESPONSE_HEADER];
        h[0] = status;
        h[1..5].copy_from_slice(&0.5f32.to_le_bytes());
        h[5..9].copy_from_slice(&len.to_le_bytes());
        h
    }

    #[test]
    fn response_header_is_what_write_response_emits_before_the_text() {
        let mut buf = Vec::new();
        write_response(&mut buf, &resp("hola")).unwrap();
        assert_eq!(RESPONSE_HEADER, 9);
        let head: [u8; RESPONSE_HEADER] = buf[..RESPONSE_HEADER].try_into().unwrap();
        assert_eq!(response_text_len(&head).unwrap(), 4);
        assert_eq!(buf.len(), RESPONSE_HEADER + 4);
    }

    #[test]
    fn response_text_len_accepts_both_statuses_and_the_inclusive_limit() {
        assert_eq!(response_text_len(&header(0, 0)).unwrap(), 0);
        assert_eq!(response_text_len(&header(1, 0)).unwrap(), 0);
        assert_eq!(response_text_len(&header(0, 7)).unwrap(), 7);
        assert_eq!(
            response_text_len(&header(0, MAX_TEXT_BYTES as u32)).unwrap(),
            MAX_TEXT_BYTES
        );
    }

    #[test]
    fn response_text_len_rejects_oversized_length_before_reserving() {
        for len in [MAX_TEXT_BYTES as u32 + 1, u32::MAX, 1 << 31] {
            assert!(
                matches!(
                    response_text_len(&header(0, len)),
                    Err(WireError::OutOfLimits)
                ),
                "longitud {len}"
            );
        }
    }

    #[test]
    fn response_text_len_rejects_unknown_status() {
        for status in [2u8, 3, 0x7f, 0xff] {
            assert!(
                matches!(
                    response_text_len(&header(status, 0)),
                    Err(WireError::InvalidStatus)
                ),
                "estado {status}"
            );
        }
        // Con estado inválido y longitud enorme, manda el estado (se mira primero).
        assert!(matches!(
            response_text_len(&header(9, u32::MAX)),
            Err(WireError::InvalidStatus)
        ));
    }
}
