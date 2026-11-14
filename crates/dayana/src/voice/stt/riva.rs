//! Whisper de NVIDIA por gRPC (Riva), `Recognize` unario (RF-02.1, RF-02.1a, ADR-23, R-28, R-29).
//! Protobuf escrito a mano, sin `prost` ni `tonic` (C17, C18): el transporte es reqwest con `h2` y
//! los trailers `grpc-status` y `grpc-message` se leen con `http_body::Body::poll_frame`.

use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use dayana_common::secrets::ApiKey;
use dayana_voice::stt_wire::MAX_SAMPLES;
use dayana_voice::wav::wav_bytes;
use http_body::Body as _;
use reqwest::header::{HeaderMap, HeaderValue};
use tokio_util::sync::CancellationToken;

use super::openai::class;
use super::{Heard, SttError, Transcriber, understood};
use crate::providers::ProviderError;
use crate::providers::convert::invalid;
use crate::providers::errors::summary;
use crate::providers::http::{
    CONNECT_TIMEOUT, MSG_TIMEOUT, TOTAL_TIMEOUT, client_builder, network,
};

/// Ruta gRPC del `Recognize` unario (`riva_asr.proto`).
pub const PATH: &str = "/nvidia.riva.asr.RivaSpeechRecognition/Recognize";
/// Función de NVCF para Whisper; sale de build.nvidia.com y lo confirma la prueba real.
pub const FUNCTION_ID: &str = "b702f636-f60c-4a3d-a6f4-f3568c13bd7d";
/// Servidor gRPC de NVCF.
pub(crate) const SERVER: &str = "grpc.nvcf.nvidia.com:443";
/// Idioma del reconocimiento. Probado contra NVCF el 2026-11-14: con `max_alternatives = 1`,
/// `es-US` transcribe una frase en español; sin ese campo, `multi` daba 1 resultado sin alternativas.
pub(crate) const LANGUAGE: &str = "es-US";
/// Plazo de la petición; vencido, es un fallo transitorio (RF-02.1a).
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(8);
/// Tope de un mensaje gRPC (y de su marco) que se acepta de la red.
pub(crate) const MAX_MESSAGE: usize = 1 << 20;
/// Bytes de `grpc-message` que se leen; lo limpio y tapado va al error o al registro.
const MAX_GRPC_MESSAGE: usize = 1024;
/// Tope de las cabeceras (y trailers) de la respuesta: `grpc-message` no puede ser enorme.
const MAX_HEADER_LIST: u32 = 16 * 1024;

/// Frecuencia del audio que llega (16 kHz, mono).
const SAMPLE_RATE: u32 = 16_000;
/// Cabecera RIFF de `wav_bytes`: lo que sigue es el PCM de 16 bits little endian.
const WAV_HEADER: usize = 44;
/// `nvidia.riva.AudioEncoding::LINEAR_PCM` (`riva_audio.proto`).
const LINEAR_PCM: u64 = 1;
/// Cabecera del marco gRPC: compresión (1) + longitud (4).
const FRAME_HEADER: usize = 5;

/// Lo que devuelve el transporte: cuerpo (marco incluido), `grpc-status` y `grpc-message`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GrpcReply {
    pub body: Vec<u8>,
    pub status: u32,
    pub message: String,
}

/// Una llamada gRPC unaria. Las pruebas la sustituyen; la de producción va sobre reqwest.
pub trait Unary: Send + Sync {
    /// `metadata`: pares nombre en minúsculas y valor, ya completos (incluida `authorization`).
    fn unary<'a>(
        &'a self,
        path: &'a str,
        metadata: &'a [(&'static str, String)],
        body: Vec<u8>,
    ) -> Pin<Box<dyn Future<Output = Result<GrpcReply, SttError>> + Send + 'a>>;
}

// ---- Protobuf mínimo (C17) ----
// RecognizeRequest{config=1, audio=2}; RecognitionConfig{encoding=1, sample_rate_hertz=2,
// language_code=3, max_alternatives=4, audio_channel_count=7, enable_automatic_punctuation=11}; RecognizeResponse{results=1};
// SpeechRecognitionResult{alternatives=1}; SpeechRecognitionAlternative{transcript=1}.
// Etiqueta = (campo << 3) | tipo de cable; 0 = varint, 2 = longitud + bytes.

fn put_varint(out: &mut Vec<u8>, mut v: u64) {
    while v >= 0x80 {
        out.push((v & 0x7F) as u8 | 0x80);
        v >>= 7;
    }
    out.push(v as u8);
}

fn put_uint(out: &mut Vec<u8>, field: u64, v: u64) {
    put_varint(out, field << 3);
    put_varint(out, v);
}

fn put_bytes(out: &mut Vec<u8>, field: u64, v: &[u8]) {
    put_varint(out, (field << 3) | 2);
    put_varint(out, v.len() as u64);
    out.extend_from_slice(v);
}

/// `RecognizeRequest` sin marco: `config` (1) y `audio` (2, PCM de 16 bits little endian).
/// `max_alternatives = 1` es obligatorio: con el 0 por omisión, NVCF devuelve resultados sin
/// ninguna alternativa. Con `enable_automatic_punctuation`, «Hola Dayana,¿qué hora es?»; sin él,
/// «hola dayanaqué hora es» (los dos, probados contra NVCF el 2026-11-14).
#[must_use]
pub fn encode_request(pcm: &[u8]) -> Vec<u8> {
    let mut config = Vec::new();
    put_uint(&mut config, 1, LINEAR_PCM);
    put_uint(&mut config, 2, u64::from(SAMPLE_RATE));
    put_bytes(&mut config, 3, LANGUAGE.as_bytes());
    put_uint(&mut config, 4, 1);
    put_uint(&mut config, 7, 1);
    put_uint(&mut config, 11, 1);
    let mut out = Vec::with_capacity(config.len() + pcm.len() + 16);
    put_bytes(&mut out, 1, &config);
    put_bytes(&mut out, 2, pcm);
    out
}

fn malformed() -> SttError {
    SttError::Provider(invalid("respuesta de Riva mal formada"))
}

/// Separa los primeros `n` bytes de `buf`; error si no los hay.
fn take<'a>(buf: &mut &'a [u8], n: usize) -> Result<&'a [u8], SttError> {
    if n > buf.len() {
        return Err(malformed());
    }
    let (head, rest) = buf.split_at(n);
    *buf = rest;
    Ok(head)
}

/// Un varint de 10 bytes como mucho, que quepa en 64 bits.
fn take_varint(buf: &mut &[u8]) -> Result<u64, SttError> {
    let mut v = 0u64;
    for i in 0..10 {
        let Some((&b, rest)) = buf.split_first() else {
            return Err(malformed());
        };
        *buf = rest;
        // El 10.º byte solo aporta el bit 63: más es un varint de más de 64 bits.
        if i == 9 && b > 1 {
            return Err(malformed());
        }
        v |= u64::from(b & 0x7F) << (7 * i);
        if b < 0x80 {
            return Ok(v);
        }
    }
    Err(malformed())
}

/// Recorre los campos de `buf`: llama a `on` con los de tipo 2 y salta los de tipos 0, 1 y 5.
/// Cada vuelta consume al menos un byte, así que termina siempre.
fn walk<'a>(
    mut buf: &'a [u8],
    mut on: impl FnMut(u64, &'a [u8]) -> Result<(), SttError>,
) -> Result<(), SttError> {
    while !buf.is_empty() {
        let key = take_varint(&mut buf)?;
        let field = key >> 3;
        if field == 0 {
            return Err(malformed());
        }
        match key & 7 {
            0 => drop(take_varint(&mut buf)?),
            1 => drop(take(&mut buf, 8)?),
            2 => {
                let len = usize::try_from(take_varint(&mut buf)?).map_err(|_| malformed())?;
                on(field, take(&mut buf, len)?)?;
            }
            5 => drop(take(&mut buf, 4)?),
            _ => return Err(malformed()),
        }
    }
    Ok(())
}

/// El `transcript` de una alternativa (si se repite, vale el último, como en protobuf).
fn transcript(alt: &[u8]) -> Result<&str, SttError> {
    let mut text = "";
    walk(alt, |field, v| {
        if field == 1 {
            text = std::str::from_utf8(v).map_err(|_| malformed())?;
        }
        Ok(())
    })?;
    Ok(text)
}

/// Une con un espacio los `transcript` no vacíos de todos los resultados. Salta los campos
/// desconocidos (tipos de cable 0, 1, 2 y 5); lo demás, o lo que se salga del búfer o del tope,
/// es error. De cada resultado se toma la primera alternativa, la más probable; un resultado sin
/// alternativas es error (la petición pide una), y sin resultados es silencio.
///
/// # Errors
/// `SttError::Provider(Invalid)` con una entrada mal formada.
pub(crate) fn decode_response(msg: &[u8]) -> Result<String, SttError> {
    if msg.len() > MAX_MESSAGE {
        return Err(malformed());
    }
    let mut texts = Vec::new();
    let (mut results, mut alternatives) = (0usize, 0usize);
    walk(msg, |field, result| {
        if field != 1 {
            return Ok(());
        }
        results += 1;
        let mut first = None;
        walk(result, |field, alt| {
            if field == 1 {
                alternatives += 1;
                if first.is_none() {
                    first = Some(transcript(alt)?);
                }
            }
            Ok(())
        })?;
        match first {
            None => Err(SttError::Provider(invalid(
                "Riva devolvió un resultado sin alternativas",
            ))),
            Some(t) => {
                if !t.trim().is_empty() {
                    texts.push(t);
                }
                Ok(())
            }
        }
    })?;
    tracing::debug!(
        resultados = results,
        alternativas = alternatives,
        "voz: respuesta de Riva"
    );
    Ok(texts.join(" "))
}

/// Marco gRPC: 1 byte de compresión (0) + 4 de longitud big endian + el mensaje.
#[must_use]
pub fn frame(msg: &[u8]) -> Vec<u8> {
    // El mensaje va acotado por `MAX_SAMPLES` (unos 2 MB de audio): nunca llega a 4 GB.
    let len = u32::try_from(msg.len()).unwrap_or(u32::MAX);
    let mut out = Vec::with_capacity(FRAME_HEADER + msg.len());
    out.push(0);
    out.extend_from_slice(&len.to_be_bytes());
    out.extend_from_slice(msg);
    out
}

/// El único mensaje de un marco.
///
/// # Errors
/// Comprimido, cortado, con bytes de sobra o por encima de [`MAX_MESSAGE`].
pub(crate) fn unframe(buf: &[u8]) -> Result<&[u8], SttError> {
    let Some(([flag, len @ ..], msg)) = buf.split_first_chunk::<FRAME_HEADER>() else {
        return Err(SttError::Provider(invalid("marco gRPC cortado")));
    };
    if *flag != 0 {
        return Err(SttError::Provider(invalid("marco gRPC comprimido")));
    }
    let len = usize::try_from(u32::from_be_bytes(*len)).map_err(|_| malformed())?;
    if len > MAX_MESSAGE || len != msg.len() {
        return Err(SttError::Provider(invalid(
            "marco gRPC cortado, con sobra o demasiado grande",
        )));
    }
    Ok(msg)
}

/// Clase de un `grpc-status` distinto de 0.
#[must_use]
pub(crate) fn status_error(status: u32) -> ProviderError {
    match status {
        // UNAUTHENTICATED, PERMISSION_DENIED
        16 | 7 => ProviderError::Auth,
        // RESOURCE_EXHAUSTED
        8 => ProviderError::RateLimited { retry_after: None },
        // NOT_FOUND, UNIMPLEMENTED: el `function-id` o la ruta ya no existen
        5 | 12 => ProviderError::ModelNotFound,
        // INVALID_ARGUMENT: la petición fija está mal (configuración rota)
        3 => ProviderError::Invalid(format!("grpc-status {status}")),
        // DEADLINE_EXCEEDED, UNAVAILABLE y el resto
        _ => ProviderError::Transient(format!("grpc-status {status}")),
    }
}

/// Transcriptor de NVIDIA. `Debug` no muestra la clave.
pub struct RivaTranscriber {
    key: ApiKey,
    transport: Box<dyn Unary>,
}

impl std::fmt::Debug for RivaTranscriber {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RivaTranscriber")
            .field("key", &self.key)
            .finish_non_exhaustive()
    }
}

impl RivaTranscriber {
    /// Con el transporte dado (las pruebas).
    #[must_use]
    pub fn new(key: ApiKey, transport: Box<dyn Unary>) -> RivaTranscriber {
        RivaTranscriber { key, transport }
    }

    /// Con el transporte de producción: reqwest a [`SERVER`], solo HTTPS y `h2`.
    ///
    /// # Errors
    /// `SttError::Helper` si el cliente no se puede construir.
    pub fn for_production(key: ApiKey) -> Result<RivaTranscriber, SttError> {
        // `https_only`; el ALPN de rustls ofrece `h2`, que es lo que habla gRPC.
        let client = client(true)
            .build()
            .map_err(|_| SttError::Helper("no se pudo crear el cliente HTTP".into()))?;
        Ok(RivaTranscriber::new(
            key,
            Box::new(ReqwestUnary {
                client,
                base: format!("https://{SERVER}"),
            }),
        ))
    }

    /// La clase de `status` con el `grpc-message` (ya acotado a [`MAX_GRPC_MESSAGE`] bytes) con
    /// la clave tapada, saneado y recortado como en `classify_error`.
    fn reply_error(&self, status: u32, message: &str) -> SttError {
        let key = self.key.expose();
        // Se tapa antes de recortar a 200 caracteres: 1 KiB son al menos 256, así que una clave
        // que empiece antes del corte cabe entera en lo leído.
        let message = if key.is_empty() {
            message.to_owned()
        } else {
            message.replace(key, "***")
        };
        let detail = if message.trim().is_empty() {
            format!("grpc-status {status}")
        } else {
            format!("grpc-status {status}: {}", summary(Some(&message), 0))
        };
        SttError::from(with_detail(status_error(status), detail))
    }

    async fn request(&self, pcm: &[u8], cancel: &CancellationToken) -> Result<Heard, SttError> {
        let metadata = [
            ("content-type", "application/grpc".to_owned()),
            ("te", "trailers".to_owned()),
            ("authorization", format!("Bearer {}", self.key.expose())),
            ("function-id", FUNCTION_ID.to_owned()),
        ];
        let body = frame(&encode_request(pcm));
        let call =
            tokio::time::timeout(REQUEST_TIMEOUT, self.transport.unary(PATH, &metadata, body));
        let reply = tokio::select! {
            biased;
            () = cancel.cancelled() => return Err(SttError::Cancelled),
            r = call => r.map_err(|_| ProviderError::Transient(MSG_TIMEOUT.into()))??,
        };
        if reply.status != 0 {
            return Err(self.reply_error(reply.status, &reply.message));
        }
        let text = decode_response(unframe(&reply.body)?)?;
        understood(Ok(Heard {
            text,
            no_speech: None,
        }))
    }
}

impl Transcriber for RivaTranscriber {
    fn name(&self) -> &'static str {
        "nvidia"
    }

    fn transcribe<'a>(
        &'a mut self,
        audio: &'a [f32],
        cancel: &'a CancellationToken,
    ) -> Pin<Box<dyn Future<Output = Result<Heard, SttError>> + Send + 'a>> {
        Box::pin(async move {
            // El mismo tope que el local: lo que pasa de ahí no es una orden.
            if audio.len() > MAX_SAMPLES {
                return Err(SttError::TooLong);
            }
            let wav = wav_bytes(audio, SAMPLE_RATE).ok_or(SttError::TooLong)?;
            let pcm = wav.get(WAV_HEADER..).ok_or(SttError::TooLong)?;
            let start = tokio::time::Instant::now();
            let got = self.request(pcm, cancel).await;
            // Solo duración, tamaño y clase: ni el texto ni el mensaje del proveedor (ese va
            // limpio en el error o en `with_detail`).
            tracing::debug!(
                proveedor = "nvidia",
                ms = start.elapsed().as_millis(),
                bytes = pcm.len(),
                class = class(&got),
                "voz: whisper remoto"
            );
            got
        })
    }
}

/// Transporte de producción: un `POST` HTTP/2 por reqwest.
struct ReqwestUnary {
    client: reqwest::Client,
    /// `https://` + [`SERVER`].
    base: String,
}

impl Unary for ReqwestUnary {
    fn unary<'a>(
        &'a self,
        path: &'a str,
        metadata: &'a [(&'static str, String)],
        body: Vec<u8>,
    ) -> Pin<Box<dyn Future<Output = Result<GrpcReply, SttError>> + Send + 'a>> {
        Box::pin(async move {
            let mut request = self.client.post(format!("{}{path}", self.base)).body(body);
            for (name, value) in metadata {
                // Una clave que no vale como cabecera no puede autenticar (como `key_header`).
                let mut v = HeaderValue::from_str(value).map_err(|_| ProviderError::Auth)?;
                v.set_sensitive(*name == "authorization");
                request = request.header(*name, v);
            }
            let resp = request.send().await.map_err(network)?;
            if resp.version() != reqwest::Version::HTTP_2 {
                return Err(SttError::Provider(invalid("Riva no respondió por HTTP/2")));
            }
            let http = resp.status().as_u16();
            // Trailers-only: un error puede llegar con `grpc-status` en las cabeceras.
            let headers = resp.headers().clone();
            let body = reqwest::Body::from(resp);
            let mut body = std::pin::pin!(body);
            let mut data = Vec::new();
            let mut trailers = None;
            while let Some(frame) = std::future::poll_fn(|cx| body.as_mut().poll_frame(cx)).await {
                match frame.map_err(network)?.into_data() {
                    Ok(chunk) => {
                        if data.len() + chunk.len() > FRAME_HEADER + MAX_MESSAGE {
                            return Err(SttError::Provider(invalid("respuesta demasiado grande")));
                        }
                        data.extend_from_slice(&chunk);
                    }
                    Err(frame) => {
                        if let Some(t) = frame.trailers_ref() {
                            trailers = Some(t.clone());
                        }
                    }
                }
            }
            let meta = trailers.as_ref().unwrap_or(&headers);
            let Some(status) = grpc_status(meta).or_else(|| grpc_status(&headers)) else {
                // Sin gRPC (un proxy o la pasarela de NVCF): la clase sale del código HTTP.
                return Err(SttError::Provider(http_error(http, &headers)));
            };
            let message = match meta
                .get("grpc-message")
                .or_else(|| headers.get("grpc-message"))
            {
                // Se recorta antes de convertir: nunca se copia una cabecera entera.
                Some(v) => {
                    let b = v.as_bytes();
                    String::from_utf8_lossy(&b[..b.len().min(MAX_GRPC_MESSAGE)]).into_owned()
                }
                None => String::new(),
            };
            Ok(GrpcReply {
                body: data,
                status,
                message,
            })
        })
    }
}

/// El cliente de Riva: el de los proveedores con un tope de cabeceras.
fn client(https_only: bool) -> reqwest::ClientBuilder {
    client_builder(CONNECT_TIMEOUT, TOTAL_TIMEOUT, https_only)
        .http2_max_header_list_size(MAX_HEADER_LIST)
}

/// Una respuesta sin `grpc-status`, por su código HTTP. El código va en el texto o en el registro.
fn http_error(http: u16, headers: &HeaderMap) -> ProviderError {
    let e = match http {
        401 | 403 => ProviderError::Auth,
        404 => ProviderError::ModelNotFound,
        // Solo segundos enteros; el `Fallback` lo acota a su rango.
        429 => ProviderError::RateLimited {
            retry_after: match headers
                .get(reqwest::header::RETRY_AFTER)
                .map(|v| v.to_str().map(|s| s.trim().parse::<u64>()))
            {
                Some(Ok(Ok(n))) => Some(Duration::from_secs(n)),
                // Ausente, una fecha HTTP o basura: el enfriamiento por defecto.
                _ => None,
            },
        },
        _ => ProviderError::Transient(String::new()),
    };
    with_detail(e, format!("HTTP {http} sin grpc-status"))
}

/// Pone `detail` (ya limpio) en el texto del error; las clases sin texto lo dejan en el registro,
/// con `warn!` las que no se curan solas.
fn with_detail(e: ProviderError, detail: String) -> ProviderError {
    match e {
        ProviderError::Transient(_) => ProviderError::Transient(detail),
        ProviderError::Invalid(_) => ProviderError::Invalid(detail),
        e @ (ProviderError::Auth | ProviderError::ModelNotFound) => {
            tracing::warn!(detalle = %detail, "voz: Riva rechazó la petición ({e})");
            e
        }
        e => {
            tracing::debug!(detalle = %detail, "voz: Riva rechazó la petición ({e})");
            e
        }
    }
}

/// `grpc-status` como número; ausente o ilegible = `None`.
fn grpc_status(meta: &HeaderMap) -> Option<u32> {
    match std::str::from_utf8(meta.get("grpc-status")?.as_bytes()).map(|s| s.trim().parse()) {
        Ok(Ok(n)) => Some(n),
        // Ilegible cuenta como ausente: el llamador lo trata como fallo transitorio.
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    // En pruebas, un fallo de preparación debe abortar con mensaje.
    #![allow(clippy::expect_used, clippy::unwrap_used)]

    use super::*;

    // Campos del `.proto` oficial (C17): RecognizeRequest{config=1, audio=2};
    // RecognitionConfig{encoding=1, sample_rate_hertz=2, language_code=3, max_alternatives=4,
    // audio_channel_count=7, enable_automatic_punctuation=11}.
    // Etiqueta = (campo << 3) | tipo; tipo 0 = varint, 2 = longitud + bytes.
    //   config: 08 01 (LINEAR_PCM) | 10 80 7D (16000 = 0x3E80 -> 0x80 0x7D)
    //           | 1A 05 'e' 's' '-' 'U' 'S' | 20 01 (una alternativa) | 38 01 (mono)
    //           | 58 01 (puntuación: 11 << 3 = 0x58, true)         => 18 bytes = 0x12
    //   request: 0A 12 <config> | 12 04 <audio de 4 bytes>
    // Variante probada contra NVCF el 2026-11-14 (ver `LANGUAGE`).
    const REQUEST_PCM4: [u8; 4] = [1, 2, 3, 4];
    const CONFIG_END: usize = 20;
    const REQUEST_BYTES: [u8; 26] = [
        0x0A, 0x12, 0x08, 0x01, 0x10, 0x80, 0x7D, 0x1A, 0x05, 0x65, 0x73, 0x2D, 0x55, 0x53, 0x20,
        0x01, 0x38, 0x01, 0x58, 0x01, 0x12, 0x04, 1, 2, 3, 4,
    ];

    // transcript = campo 1 de la alternativa, alternativa = campo 1 del resultado, resultado =
    // campo 1 de la respuesta. "hola" = 68 6F 6C 61:
    //   alternativa: 0A 04 hola (6) | resultado: 0A 06 <alt> (8) | respuesta: 0A 08 <res>
    const HOLA: [u8; 10] = [0x0A, 0x08, 0x0A, 0x06, 0x0A, 0x04, 0x68, 0x6F, 0x6C, 0x61];

    #[test]
    fn una_peticion_conocida_se_codifica_en_los_bytes_esperados() {
        assert_eq!(encode_request(&REQUEST_PCM4), REQUEST_BYTES);
    }

    #[test]
    fn una_peticion_sin_audio_lleva_el_campo_audio_vacio() {
        let b = encode_request(&[]);
        assert_eq!(
            &b[..CONFIG_END],
            &REQUEST_BYTES[..CONFIG_END],
            "la config no cambia"
        );
        assert_eq!(&b[CONFIG_END..], &[0x12, 0x00]);
    }

    #[test]
    fn una_respuesta_conocida_se_decodifica_en_el_texto() {
        assert_eq!(decode_response(&HOLA).expect("texto"), "hola");
    }

    #[test]
    fn con_varios_resultados_los_textos_se_unen_con_un_espacio() {
        // Segundo resultado "mundo" (6D 75 6E 64 6F): alt 0A 05 .. (7), res 0A 07 .. (9).
        let mut b = HOLA.to_vec();
        b.extend_from_slice(&[
            0x0A, 0x09, 0x0A, 0x07, 0x0A, 0x05, 0x6D, 0x75, 0x6E, 0x64, 0x6F,
        ]);
        assert_eq!(decode_response(&b).expect("texto"), "hola mundo");
    }

    #[test]
    fn una_respuesta_sin_resultados_es_silencio_y_un_resultado_sin_alternativas_es_error() {
        assert_eq!(decode_response(&[]).expect("vacío"), "");
        assert!(matches!(
            decode_response(&[0x0A, 0x00]),
            Err(SttError::Provider(ProviderError::Invalid(_)))
        ));
    }

    #[test]
    fn gana_la_primera_alternativa() {
        // alt1 = 0A 04 hola (6), alt2 = 0A 05 adios (7); resultado = 0A 06 alt1 0A 07 alt2 (17).
        let mut b = vec![0x0A, 0x11, 0x0A, 0x06, 0x0A, 0x04, 0x68, 0x6F, 0x6C, 0x61];
        b.extend_from_slice(&[0x0A, 0x07, 0x0A, 0x05, b'a', b'd', b'i', b'o', b's']);
        assert_eq!(decode_response(&b).expect("texto"), "hola");
    }

    #[test]
    fn los_textos_vacios_no_se_unen() {
        // Un resultado con transcript "" (0A 04 0A 02 0A 00) y luego "hola".
        let mut b = vec![0x0A, 0x04, 0x0A, 0x02, 0x0A, 0x00];
        b.extend_from_slice(&HOLA);
        assert_eq!(decode_response(&b).expect("texto"), "hola");
    }

    #[test]
    fn exactamente_el_tope_pasa() {
        // Pares 10 10 = campo 2 varint: un mensaje válido de MAX_MESSAGE bytes.
        assert_eq!(decode_response(&vec![0x10; MAX_MESSAGE]).expect("tope"), "");
        let msg = vec![0x10; MAX_MESSAGE];
        assert_eq!(unframe(&frame(&msg)).expect("tope").len(), MAX_MESSAGE);
    }

    #[test]
    fn el_decimo_byte_del_varint_solo_puede_ser_0_o_1() {
        let varint = |last: u8| {
            let mut v = vec![0x10];
            v.extend_from_slice(&[0x80; 9]);
            v.push(last);
            v
        };
        assert!(decode_response(&varint(0x01)).is_ok(), "bit 63");
        assert!(decode_response(&varint(0x02)).is_err(), "más de 64 bits");
    }

    #[test]
    fn los_campos_desconocidos_de_los_tipos_0_1_2_y_5_se_saltan() {
        // En la raíz: campo 2 varint (10 05), campo 3 fixed64 (19 + 8), campo 4 bytes (22 02 AA BB),
        // campo 5 fixed32 (2D + 4). Dentro de la alternativa: confidence = campo 2 float (15 + 4).
        let mut b = vec![
            0x10, 0x05, 0x19, 1, 2, 3, 4, 5, 6, 7, 8, 0x22, 0x02, 0xAA, 0xBB,
        ];
        b.extend_from_slice(&[0x2D, 9, 9, 9, 9]);
        // resultado = 0A 0B alt, alt = 0A 04 hola 15 00 00 80 3F (11 bytes), resultado 13 bytes
        b.extend_from_slice(&[0x0A, 0x0D, 0x0A, 0x0B, 0x0A, 0x04, 0x68, 0x6F, 0x6C, 0x61]);
        b.extend_from_slice(&[0x15, 0x00, 0x00, 0x80, 0x3F]);
        assert_eq!(decode_response(&b).expect("texto"), "hola");
    }

    #[test]
    fn las_entradas_hostiles_dan_error_y_nunca_panico() {
        let mut varint_largo = vec![0x10];
        varint_largo.extend_from_slice(&[0x80; 10]);
        varint_largo.push(0x01); // 11 bytes de varint
        let casos: Vec<(&str, Vec<u8>)> = vec![
            ("varint de más de 10 bytes", varint_largo),
            ("varint cortado", vec![0x10, 0x80]),
            ("etiqueta cortada", vec![0x80]),
            ("campo 0", vec![0x00, 0x01]),
            ("longitud fuera del búfer", vec![0x0A, 0x05, 0x41]),
            ("longitud enorme", vec![0x0A, 0xFF, 0xFF, 0xFF, 0xFF, 0x0F]),
            ("longitud que no cabe en usize/u64", {
                let mut v = vec![0x0A];
                v.extend_from_slice(&[0xFF; 9]);
                v.push(0x01);
                v
            }),
            ("fixed64 cortado", vec![0x19, 1, 2, 3]),
            ("fixed32 cortado", vec![0x2D, 1, 2]),
            ("tipo de cable 3", vec![0x0B]),
            ("tipo de cable 4", vec![0x0C]),
            ("tipo de cable 6", vec![0x0E]),
            ("tipo de cable 7", vec![0x0F]),
            ("tipo de cable 3 anidado", vec![0x0A, 0x01, 0x0B]),
            ("UTF-8 inválido en el texto", {
                vec![0x0A, 0x08, 0x0A, 0x06, 0x0A, 0x04, 0xFF, 0xFE, 0xFD, 0xFC]
            }),
            ("por encima del tope", vec![0x10; MAX_MESSAGE + 1]),
        ];
        for (nombre, b) in casos {
            assert!(decode_response(&b).is_err(), "{nombre}");
        }
    }

    #[test]
    fn ningun_par_de_bytes_hace_panico() {
        for a in 0..=255u8 {
            for c in 0..=255u8 {
                drop(decode_response(&[a, c]));
                drop(decode_response(&[a, c, 0x41]));
                drop(unframe(&[a, c]));
            }
        }
    }

    #[test]
    fn el_marco_lleva_cero_y_la_longitud_big_endian() {
        assert_eq!(frame(&[]), [0, 0, 0, 0, 0]);
        assert_eq!(frame(b"abc"), [0, 0, 0, 0, 3, b'a', b'b', b'c']);
        let grande = vec![7u8; 0x0102];
        let f = frame(&grande);
        assert_eq!(&f[..5], &[0, 0, 0, 0x01, 0x02]);
        assert_eq!(unframe(&f).expect("marco"), &grande[..]);
    }

    #[test]
    fn un_marco_comprimido_cortado_o_demasiado_grande_es_error() {
        assert!(unframe(&[1, 0, 0, 0, 1, 9]).is_err(), "flag 1 = comprimido");
        assert!(unframe(&[2, 0, 0, 0, 0]).is_err(), "flag desconocido");
        assert!(unframe(&[]).is_err(), "sin cabecera");
        assert!(unframe(&[0, 0, 0, 0]).is_err(), "cabecera cortada");
        assert!(unframe(&[0, 0, 0, 0, 3, 1, 2]).is_err(), "cuerpo cortado");
        assert!(unframe(&[0, 0, 0, 0, 1, 1, 2]).is_err(), "bytes de sobra");
        let len = u32::try_from(MAX_MESSAGE + 1).expect("cabe");
        let mut grande = vec![0];
        grande.extend_from_slice(&len.to_be_bytes());
        grande.extend(std::iter::repeat_n(0u8, MAX_MESSAGE + 1));
        assert!(unframe(&grande).is_err(), "más del tope");
        // Longitud enorme declarada sin cuerpo: error, no una reserva de 4 GB.
        assert!(unframe(&[0, 0xFF, 0xFF, 0xFF, 0xFF]).is_err());
    }

    #[test]
    fn la_tabla_de_grpc_status_a_clase() {
        assert_eq!(status_error(16), ProviderError::Auth);
        assert_eq!(status_error(7), ProviderError::Auth);
        assert_eq!(
            status_error(8),
            ProviderError::RateLimited { retry_after: None }
        );
        assert_eq!(status_error(5), ProviderError::ModelNotFound);
        assert_eq!(status_error(12), ProviderError::ModelNotFound);
        for transient in [4, 14, 1, 2, 13, 15, 99] {
            assert!(
                matches!(status_error(transient), ProviderError::Transient(_)),
                "{transient}"
            );
        }
        assert!(matches!(status_error(3), ProviderError::Invalid(_)));
    }

    #[test]
    fn las_constantes_son_las_del_plan() {
        assert_eq!(PATH, "/nvidia.riva.asr.RivaSpeechRecognition/Recognize");
        assert_eq!(FUNCTION_ID, "b702f636-f60c-4a3d-a6f4-f3568c13bd7d");
        assert_eq!(SERVER, "grpc.nvcf.nvidia.com:443");
        assert_eq!(LANGUAGE, "es-US");
        assert_eq!(REQUEST_TIMEOUT, Duration::from_secs(8));
    }

    // ---- Transporte real contra un servidor h2c local (sin TLS ni red) ----

    const KEY: &str = "nvapi-test-clave-123";

    /// Lo que contesta el servidor: estado HTTP, cabeceras, cuerpo y trailers.
    struct Answer {
        http: u16,
        headers: Vec<(&'static str, &'static str)>,
        body: Option<Vec<u8>>,
        trailers: Vec<(&'static str, &'static str)>,
    }

    /// Sirve una sola petición en un puerto efímero y devuelve la URL base.
    async fn serve(answer: Answer) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let base = format!("http://{}", listener.local_addr().expect("addr"));
        tokio::spawn(async move {
            let (sock, _) = listener.accept().await.expect("accept");
            let mut conn = h2::server::handshake(sock).await.expect("h2");
            let (_req, mut respond) = conn.accept().await.expect("petición").expect("h2");
            // La conexión se sigue atendiendo mientras se responde.
            tokio::spawn(async move { while conn.accept().await.is_some() {} });
            let mut resp = http::Response::builder().status(answer.http);
            for (k, v) in &answer.headers {
                // `from_bytes` admite bytes ≥ 0x80 (UTF-8 en crudo), como un servidor hostil.
                resp = resp.header(*k, HeaderValue::from_bytes(v.as_bytes()).expect("cabecera"));
            }
            let only_headers = answer.body.is_none() && answer.trailers.is_empty();
            let mut send = respond
                .send_response(resp.body(()).expect("respuesta"), only_headers)
                .expect("cabeceras");
            if let Some(body) = answer.body {
                // Con el cuerpo demasiado grande el cliente corta: ese error no importa.
                drop(send.send_data(body.into(), answer.trailers.is_empty()));
            }
            if !answer.trailers.is_empty() {
                let mut t = HeaderMap::new();
                for (k, v) in &answer.trailers {
                    t.insert(*k, HeaderValue::from_static(v));
                }
                drop(send.send_trailers(t));
            }
            // Que no se cierre la conexión antes de que el cliente lea.
            tokio::time::sleep(Duration::from_secs(2)).await;
        });
        base
    }

    async fn over_h2c(answer: Answer) -> Result<Heard, SttError> {
        let base = serve(answer).await;
        let client = client(false)
            .http2_prior_knowledge()
            .build()
            .expect("cliente");
        let mut t = RivaTranscriber::new(
            ApiKey::new(KEY.into()),
            Box::new(ReqwestUnary { client, base }),
        );
        t.transcribe(&[0.0, 0.5, 0.0], &CancellationToken::new())
            .await
    }

    fn hola_frame() -> Vec<u8> {
        frame(&HOLA)
    }

    #[tokio::test]
    async fn h2c_trailers_con_estado_0_y_cuerpo_dan_el_texto() {
        let got = over_h2c(Answer {
            http: 200,
            headers: vec![("content-type", "application/grpc")],
            body: Some(hola_frame()),
            trailers: vec![("grpc-status", "0")],
        })
        .await;
        assert_eq!(got.expect("texto").text, "hola");
    }

    #[tokio::test]
    async fn h2c_trailers_only_con_estado_8_es_rate_limited() {
        let got = over_h2c(Answer {
            http: 200,
            headers: vec![
                ("content-type", "application/grpc"),
                ("grpc-status", "8"),
                ("grpc-message", "demasiadas"),
            ],
            body: None,
            trailers: vec![],
        })
        .await;
        assert_eq!(
            got,
            Err(SttError::Provider(ProviderError::RateLimited {
                retry_after: None
            }))
        );
    }

    #[tokio::test]
    async fn h2c_sin_grpc_status_la_clase_sale_del_http() {
        for (http, want) in [
            (401, "auth"),
            (403, "auth"),
            (404, "model"),
            (429, "rate"),
            (500, "transient"),
            (200, "transient"),
        ] {
            let got = over_h2c(Answer {
                http,
                headers: vec![("retry-after", "7")],
                body: None,
                trailers: vec![],
            })
            .await;
            let ok = match (&got, want) {
                (Err(SttError::Provider(ProviderError::Auth)), "auth")
                | (Err(SttError::Provider(ProviderError::ModelNotFound)), "model") => true,
                (Err(SttError::Provider(ProviderError::RateLimited { retry_after })), "rate") => {
                    *retry_after == Some(Duration::from_secs(7))
                }
                (Err(SttError::Provider(ProviderError::Transient(t))), "transient") => {
                    t.contains(&format!("HTTP {http}"))
                }
                _ => false,
            };
            assert!(ok, "HTTP {http}: {got:?}, quería {want}");
        }
    }

    #[tokio::test]
    async fn h2c_un_cuerpo_mayor_que_el_tope_es_invalido() {
        let got = over_h2c(Answer {
            http: 200,
            headers: vec![("content-type", "application/grpc")],
            body: Some(vec![0; FRAME_HEADER + MAX_MESSAGE + 1]),
            trailers: vec![("grpc-status", "0")],
        })
        .await;
        assert!(
            matches!(got, Err(SttError::Provider(ProviderError::Invalid(_)))),
            "{got:?}"
        );
    }

    #[tokio::test]
    async fn h2c_el_grpc_message_va_limpio_tapado_y_acotado() {
        // La clave, controles, bidi y 3 KiB de relleno en `grpc-message`.
        let msg: &'static str = Box::leak(
            format!("token {KEY} \u{1b}[31mmal\u{202E}{}", "x".repeat(3 * 1024)).into_boxed_str(),
        );
        // Una cabecera no admite ESC (va en porcentaje, como en gRPC); el bidi va en crudo.
        let encoded: &'static str = Box::leak(msg.replace('\u{1b}', "%1B").into_boxed_str());
        let got = over_h2c(Answer {
            http: 200,
            headers: vec![("grpc-status", "14"), ("grpc-message", encoded)],
            body: None,
            trailers: vec![],
        })
        .await;
        let Err(SttError::Provider(ProviderError::Transient(text))) = got else {
            panic!("transitorio: {got:?}");
        };
        assert!(!text.contains(KEY), "{text}");
        assert!(text.contains("***"), "{text}");
        assert!(text.starts_with("grpc-status 14: "), "{text}");
        assert!(text.chars().count() <= 220, "recortado: {}", text.len());
        assert!(!text.chars().any(dayana_common::is_unsafe_char), "{text:?}");
    }
}
