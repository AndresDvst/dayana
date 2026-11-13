//! Transcripción de voz a texto (RF-02.1, ADR-21, ADR-23).

pub mod fallback;
pub mod local;

use std::future::Future;
use std::pin::Pin;

use tokio_util::sync::CancellationToken;

use crate::providers::ProviderError;

/// Lo que se oyó.
#[derive(Debug, Clone, PartialEq)]
pub struct Heard {
    pub text: String,
    /// Probabilidad de que no haya voz, en [0, 1]. `None` = el motor no la da (se trata como voz);
    /// los remotos ponen `None` o un valor en [0, 1].
    pub no_speech: Option<f32>,
}

/// Por qué no hay texto. Los mensajes nunca llevan texto transcrito.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum SttError {
    /// Fallo de un transcriptor remoto, con las clases de los proveedores (F1-U04).
    #[error("fallo del transcriptor remoto: {0}")]
    /// Nunca lleva `ProviderError::Cancelled`: `From` lo convierte en [`SttError::Cancelled`].
    Provider(ProviderError),
    /// El ayudante `dayana-stt` falló, murió o respondió algo inválido. El texto es el motivo.
    #[error("fallo del ayudante de transcripción: {0}")]
    Helper(String),
    /// Venció un plazo (10 s hasta «listo», 20 s por petición local, 8 s en el remoto).
    #[error("la transcripción tardó demasiado")]
    Timeout,
    /// Texto vacío o solo con espacios o U+FFFD: «no se entendió», nunca una orden.
    #[error("no se entendió el audio")]
    Empty,
    /// Más de `stt_wire::MAX_SAMPLES` muestras: error de entrada, no llega al ayudante.
    #[error("audio demasiado largo")]
    TooLong,
    /// Lo pidió el usuario: no enfría ni pasa al respaldo.
    #[error("cancelado")]
    Cancelled,
}

/// Un solo «cancelado»: el del proveedor es el mismo que el del usuario.
impl From<ProviderError> for SttError {
    fn from(e: ProviderError) -> SttError {
        match e {
            ProviderError::Cancelled => SttError::Cancelled,
            e => SttError::Provider(e),
        }
    }
}

/// Un transcriptor. Devuelve un `Future` en caja, como `Provider::complete`, para `Box<dyn _>`.
pub trait Transcriber: Send {
    /// Transcribe `audio` (16 kHz, mono). Debe ser seguro ante cancelación: el futuro puede
    /// soltarse a medias (un plazo externo, un `select!`) sin dejar procesos ni estado roto.
    fn transcribe<'a>(
        &'a mut self,
        audio: &'a [f32],
        cancel: &'a CancellationToken,
    ) -> Pin<Box<dyn Future<Output = Result<Heard, SttError>> + Send + 'a>>;

    /// Precarga; por defecto no hay nada que cargar.
    fn start(&mut self) -> Pin<Box<dyn Future<Output = Result<(), SttError>> + Send + '_>> {
        Box::pin(async { Ok(()) })
    }

    /// Libera lo cargado (CC-01.3); por defecto no hay nada que liberar.
    fn release(&mut self) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        Box::pin(async {})
    }
}

/// Un texto vacío, en blanco o con U+FFFD (bytes que no eran texto) es «no se entendió»: nunca
/// llega como una orden.
fn understood(heard: Result<Heard, SttError>) -> Result<Heard, SttError> {
    match heard {
        Ok(h) if h.text.trim().is_empty() || h.text.contains('\u{FFFD}') => Err(SttError::Empty),
        other => other,
    }
}
