//! Lo de `pdftotext` común a Linux y Windows (W-12c): los límites, el argv, el error y el mapeo de la
//! salida.

use crate::exec::CmdOutput;
use dayana_common::is_unsafe_char;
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
    #[cfg(all(test, target_os = "linux"))]
    pub(crate) fn message(&self) -> &str {
        match self {
            PdfError::Refused(msg) | PdfError::Unusable { msg, .. } => msg,
            PdfError::Failed { msg, .. } => msg,
            PdfError::Cancelled => crate::tools::CANCELLED,
        }
    }
}

/// El argv fijo: `<prog> -q -enc UTF-8 -nopgbrk -l 20 -- <pdf> -`.
pub(super) fn pdf_argv(prog: String, pdf: String) -> Vec<String> {
    let pages = PDF_PAGES.to_string();
    [
        &prog, "-q", "-enc", "UTF-8", "-nopgbrk", "-l", &pages, "--", &pdf, "-",
    ]
    .map(str::to_owned)
    .to_vec()
}

/// Mapea el [`CmdOutput`] en el orden de P5 y limpia el texto (P6).
pub(super) fn outcome(out: &CmdOutput) -> Result<String, PdfError> {
    // El stderr nunca llega al texto ni a los mensajes: solo su tamaño, al registro.
    if !out.stderr.is_empty() {
        tracing::warn!(
            bytes = out.stderr.len(),
            "fs.pdf: pdftotext escribió en stderr"
        );
    }
    if let Some(e) = &out.launch_error {
        return Err(PdfError::Failed {
            msg: format!("no se pudo lanzar `pdftotext`: {e}"),
            exit_code: None,
        });
    }
    if out.left_running {
        return Err(PdfError::Failed {
            msg: "`pdftotext` no terminó y no se pudo parar; no se leyó el PDF".to_owned(),
            exit_code: out.exit_code,
        });
    }
    if out.cancelled {
        return Err(PdfError::Cancelled);
    }
    if out.timed_out {
        return Err(PdfError::Failed {
            msg: "`pdftotext` tardó más de 15 s; no se leyó el PDF".to_owned(),
            exit_code: out.exit_code,
        });
    }
    if out.signal.is_some() {
        return Err(PdfError::Failed {
            msg: "`pdftotext` terminó por una señal; no se leyó el PDF".to_owned(),
            exit_code: out.exit_code,
        });
    }
    match out.exit_code {
        // 1: no se pudo abrir o leer el PDF.
        Some(1) => Err(PdfError::Unusable {
            msg: "`pdftotext` no pudo leer el PDF; puede estar dañado o protegido",
            exit_code: Some(1),
        }),
        // 3: el PDF no permite copiar el texto (permisos).
        Some(3) => Err(PdfError::Unusable {
            msg: "El PDF no permite copiar su texto",
            exit_code: Some(3),
        }),
        // Otro código distinto de 0.
        Some(code) if code != 0 => Err(PdfError::Failed {
            msg: format!("`pdftotext` falló (código {code}); no se leyó el PDF"),
            exit_code: Some(code),
        }),
        None => Err(PdfError::Failed {
            msg: "`pdftotext` no terminó bien; no se leyó el PDF".to_owned(),
            exit_code: None,
        }),
        Some(_) => text(out),
    }
}

/// El texto ya limpio (P6), o el rechazo si no queda nada legible o no es UTF-8.
fn text(out: &CmdOutput) -> Result<String, PdfError> {
    // Solo se considera recortado si el tope llenó el stdout **y** quedaban datos: un stderr
    // descartado con un stdout corto no es un recorte del texto.
    let raw = &out.stdout;
    let more = raw.len() == PDF_CAP && out.discarded_bytes > 0;
    let len = match std::str::from_utf8(raw) {
        Ok(_) => raw.len(),
        Err(e) if more && e.error_len().is_none() => e.valid_up_to(),
        Err(_) => {
            return Err(PdfError::Unusable {
                msg: "El texto del PDF no es UTF-8 válido; no se leyó",
                exit_code: Some(0),
            });
        }
    };
    let slice = raw.get(..len).unwrap_or(raw);
    let clean = clean_text(slice);
    if clean.trim().is_empty() {
        return Err(PdfError::Unusable {
            msg: "Ese PDF no tiene texto que pueda leer; puede ser escaneado",
            exit_code: Some(0),
        });
    }
    if !more {
        return Ok(clean);
    }
    let total = raw.len().saturating_add(out.discarded_bytes);
    Ok(format!(
        "{clean}\n(recortado: {} KiB de unos {} KiB)",
        PDF_CAP / 1024,
        total.div_ceil(1024)
    ))
}

/// P6: lo que no debe esconderse en el texto (control, bidi y ancho cero) pasa a espacio, salvo
/// `\n` y `\t`, que se conservan.
fn clean_text(raw: &[u8]) -> String {
    let text = String::from_utf8_lossy(raw);
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if c == '\n' || c == '\t' {
            out.push(c);
        } else if is_unsafe_char(c) {
            out.push(' ');
        } else {
            out.push(c);
        }
    }
    out
}
