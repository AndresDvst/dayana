//! Transcripción de voz a texto (RF-02.1, ADR-21, ADR-23).

pub mod fallback;
#[cfg(target_os = "linux")]
pub mod local;
pub mod openai;
pub mod riva;

use std::future::Future;
use std::pin::Pin;

use dayana_common::{cut_chars, is_unsafe_char};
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
    /// Venció un plazo (10 s hasta «listo», de 15 a 25 s por petición local, 8 s en el remoto).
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
    /// Otra transcripción tiene el Whisper local y no lo soltó en `READY_TIMEOUT` (ADR-37). No es un
    /// fallo de Whisper.
    #[error("el Whisper local está ocupado")]
    Busy,
    /// Quedan menos de `WHISPER_NEED_MB` de RAM: no se carga el Whisper local (W-13a). No enfría ni
    /// manda el audio a ningún remoto.
    #[error("no hay memoria para Whisper local")]
    NoMemory,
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

    /// Nombre para los avisos del respaldo; los remotos dan el de su proveedor.
    fn name(&self) -> &'static str {
        "remoto"
    }

    /// Libera lo cargado (CC-01.3); por defecto no hay nada que liberar.
    fn release(&mut self) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        Box::pin(async {})
    }
}

/// Caracteres máximos de un texto transcrito: más es un motor desbocado o un remoto hostil.
const MAX_TEXT_CHARS: usize = 2_000;

/// Un texto vacío, en blanco o con U+FFFD (bytes que no eran texto) es «no se entendió»: nunca
/// llega como una orden. El resto se sanea (controles, bidi y separadores de línea a espacio,
/// porque el texto acaba en la isla, en el registro de acciones y en el modelo) y se acota.
fn understood(heard: Result<Heard, SttError>) -> Result<Heard, SttError> {
    match heard {
        Ok(h) if h.text.contains('\u{FFFD}') => Err(SttError::Empty),
        Ok(Heard { text, no_speech }) => {
            let text = cut_chars(
                text.chars()
                    .map(|c| if is_unsafe_char(c) { ' ' } else { c }),
                MAX_TEXT_CHARS,
            );
            if text.trim().is_empty() {
                Err(SttError::Empty)
            } else {
                Ok(Heard { text, no_speech })
            }
        }
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn said(text: &str) -> Result<Heard, SttError> {
        understood(Ok(Heard {
            text: text.into(),
            no_speech: Some(0.2),
        }))
    }

    #[test]
    fn controles_y_bidi_pasan_a_espacio() {
        let h = said("\u{202E}x\u{1b}[31m\u{2028}y\nz").expect("texto");
        assert_eq!(h.text, " x [31m y z");
        assert_eq!(h.no_speech, Some(0.2));
    }

    #[test]
    fn solo_invisibles_es_no_se_entendio() {
        assert_eq!(said("\u{200B}\u{202E}\n"), Err(SttError::Empty));
    }

    #[test]
    fn un_mega_se_acota_a_2000_caracteres() {
        let h = said(&"a".repeat(1 << 20)).expect("texto");
        assert_eq!(MAX_TEXT_CHARS, 2_000);
        assert_eq!(h.text.chars().count(), MAX_TEXT_CHARS);
        assert!(h.text.ends_with('…'));
    }
}
