//! Lo de `pdftotext` común a Linux y Windows (W-12c): los límites y el error.

use std::time::Duration;

/// Lo más que puede medir el PDF (20 MiB): se mira por `fstat` antes de lanzar nada.
pub(crate) const PDF_MAX_BYTES: u64 = 20 * 1024 * 1024;
/// Páginas que se leen como mucho (`-l 20`).
pub(crate) const PDF_PAGES: usize = 20;
/// Lo que espera `pdftotext` a terminar.
pub(crate) const PDF_TIMEOUT: Duration = Duration::from_secs(15);
/// Lo más que se lee de la salida del PDF (G0-7 = B, §7 del plan): 32 KiB por canal.
pub(crate) const PDF_CAP: usize = 32 * 1024;

/// Por qué no se pudo devolver el texto de un PDF.
///
/// El turno lo traduce a `TurnError::AttachRefused`/`AttachFailed` (`agent/turn/attach.rs`). La
/// separación importa por dos lados: si `pdftotext` **llegó a lanzarse** (todo salvo `Refused`), el
/// turno deja su fila en `actions` (RF-08.3); y `Refused`/`Unusable` son casos que el modelo puede
/// explicar y el usuario corregir, mientras que `Failed` son fallos de la extracción.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum PdfError {
    /// Antes de lanzar nada: sin `pdftotext`, no es un archivo normal, pasa de 20 MiB o la ruta no
    /// es texto. No se ejecutó nada.
    Refused(&'static str),
    /// `pdftotext` se lanzó y no dio texto útil: códigos 1 y 3, salida vacía o no UTF-8.
    Unusable {
        msg: &'static str,
        exit_code: Option<i32>,
    },
    /// `pdftotext` se lanzó (o se intentó) y no llegó a buen término: no arrancó, plazo agotado,
    /// señal u otro código.
    Failed { msg: String, exit_code: Option<i32> },
    /// El usuario pidió parar mientras corría `pdftotext`.
    Cancelled,
}

impl PdfError {
    /// El texto que ve el modelo, sin depender del tipo que lo envuelva al final. Solo lo usan las
    /// pruebas: el demonio traduce el `PdfError` a `TurnError` y de ahí sale el mensaje.
    #[cfg(test)]
    pub(crate) fn message(&self) -> &str {
        match self {
            PdfError::Refused(msg) | PdfError::Unusable { msg, .. } => msg,
            PdfError::Failed { msg, .. } => msg,
            PdfError::Cancelled => crate::tools::CANCELLED,
        }
    }
}
