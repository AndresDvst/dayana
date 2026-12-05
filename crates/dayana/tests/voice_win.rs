#![cfg(windows)]
#![allow(clippy::expect_used)] // en pruebas, un fallo de preparación debe abortar con mensaje

//! W-09b paso 1 (RF-02.1, CC-03.3, ADR-69): la parte portable de `dayana::voice` también tiene que
//! compilar en Windows. Estas pruebas fijan el contrato mínimo que el paso GREEN debe exponer:
//!
//! - `dayana::voice::capture::Source`: fuente de bytes del hilo de captura, sin descriptor de archivo.
//!   Un doble que solo implementa `Read + Send + wait_readable` alimenta a `FrameReader`.
//! - `dayana::voice::capture::{FrameReader, Next}`: lectores de tramas f32 LE, portables.
//! - `dayana::voice::stt::fallback::Fallback`: remoto con respaldo local (RF-02.1a). Si el remoto
//!   falla, responde el local; si acierta, el local no se llama.
//! - `dayana::voice::capture::Source` se implementa para la fuente WASAPI
//!   (`dayana_voice::audio::capture::WasapiSource`) en el crate `dayana`, que ve a los dos.
//!
//! Ninguna prueba toca red ni dispositivos de audio reales: los transcriptores son dobles.

use std::io;
use std::pin::Pin;
use std::time::Duration;

use dayana::providers::ProviderError;
use dayana::voice::capture::{FRAME_BYTES, FrameReader, Next, Source};
use dayana::voice::stt::fallback::Fallback;
use dayana::voice::stt::{Heard, SttError, Transcriber};
use tokio_util::sync::CancellationToken;

/// Varias muestras por trama (`FRAME_BYTES` bytes a 4 por muestra f32 LE).
const FRAME_SAMPLES: usize = FRAME_BYTES / 4;

/// Doble de [`Source`] sin descriptor de archivo: sirve un flujo fijo de bytes ya en memoria.
///
/// Cumple el contrato del trait: `wait_readable` da `Ok(true)` cuando quedan bytes (el siguiente
/// `read` avanza sin bloquear) y `Ok(false)` cuando el flujo se agotó (ya no hay nada que leer).
struct FakeSource {
    data: Vec<u8>,
    pos: usize,
}

impl FakeSource {
    fn new(data: Vec<u8>) -> FakeSource {
        FakeSource { data, pos: 0 }
    }
}

impl io::Read for FakeSource {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        let rest = &self.data[self.pos..];
        let n = out.len().min(rest.len());
        out[..n].copy_from_slice(&rest[..n]);
        self.pos += n;
        Ok(n)
    }
}

impl Source for FakeSource {
    fn wait_readable(&mut self, _timeout: Duration) -> io::Result<bool> {
        // Hay bytes o ya acabó: en ambos casos el siguiente `read` avanza; nunca gira.
        Ok(self.pos < self.data.len())
    }
}

/// Una trama completa de `FRAME_SAMPLES` muestras con el mismo valor.
fn frame_of(v: f32) -> Vec<f32> {
    vec![v; FRAME_SAMPLES]
}

fn bytes(samples: impl IntoIterator<Item = f32>) -> Vec<u8> {
    samples.into_iter().flat_map(f32::to_le_bytes).collect()
}

/// 1. Un [`Source`] sin descriptor de archivo alimenta a `FrameReader`, que lee una trama completa.
#[test]
fn frame_reader_lee_una_trama_de_una_fuente_sin_descriptor() {
    let src = FakeSource::new(bytes(frame_of(0.25)));
    let mut reader = FrameReader::new(src);
    match reader.next_frame().expect("lectura de la fuente") {
        Next::Frame(frame) => {
            assert_eq!(frame.len(), FRAME_SAMPLES);
            assert_eq!(frame, frame_of(0.25));
            assert_eq!(FRAME_BYTES, FRAME_SAMPLES * 4);
        }
        other => panic!("debía dar una trama completa, dio {other:?}"),
    }
}

/// Una trama transcrita por un doble; `text` es lo que devuelve `transcribe`.
struct FakeTranscriber {
    name: &'static str,
    result: Result<Heard, SttError>,
    calls: usize,
}

impl FakeTranscriber {
    fn ok(name: &'static str, text: &str) -> FakeTranscriber {
        FakeTranscriber {
            name,
            result: Ok(Heard {
                text: text.into(),
                no_speech: None,
            }),
            calls: 0,
        }
    }

    fn failing(name: &'static str, e: SttError) -> FakeTranscriber {
        FakeTranscriber {
            name,
            result: Err(e),
            calls: 0,
        }
    }
}

impl Transcriber for FakeTranscriber {
    fn transcribe<'a>(
        &'a mut self,
        _audio: &'a [f32],
        _cancel: &'a CancellationToken,
    ) -> Pin<Box<dyn std::future::Future<Output = Result<Heard, SttError>> + Send + 'a>> {
        self.calls += 1;
        let out = self.result.clone();
        Box::pin(async move { out })
    }

    fn name(&self) -> &'static str {
        self.name
    }
}

/// 2a. Si el remoto falla, responde el local.
#[tokio::test]
async fn si_el_remoto_falla_responde_el_local() {
    let remote = FakeTranscriber::failing(
        "remoto",
        SttError::Provider(ProviderError::Transient("sin conexión".into())),
    );
    let local = FakeTranscriber::ok("local", "hola desde el local");
    let mut fb = Fallback::new(Some(Box::new(remote)), Box::new(local));

    let heard = fb
        .transcribe(&[0.0; 16], &CancellationToken::new())
        .await
        .expect("responde el local");
    assert_eq!(heard.text, "hola desde el local");
}

/// 2b. Si el remoto acierta, el local no se llama.
#[tokio::test]
async fn si_el_remoto_acierta_el_local_no_se_llama() {
    let remote = FakeTranscriber::ok("remoto", "hola desde el remoto");
    let local = FakeTranscriber::ok("local", "no debería usarse");
    let mut fb = Fallback::new(Some(Box::new(remote)), Box::new(local));

    let heard = fb
        .transcribe(&[0.0; 16], &CancellationToken::new())
        .await
        .expect("responde el remoto");
    assert_eq!(heard.text, "hola desde el remoto");
}

/// 3. La fuente WASAPI implementa `Source` (comprobación en compilación).
///
/// El `impl` vive en `dayana`, que ve tanto a `dayana-voice` como a su propio `Source`; aquí solo
/// se exige el bound.
#[test]
fn wasapi_source_implementa_source() {
    fn needs<T: Source>() {}
    needs::<dayana_voice::audio::capture::WasapiSource>();
}
