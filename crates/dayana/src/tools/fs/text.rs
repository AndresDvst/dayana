//! Lo de `read` y `list` que no depende del sistema: el tratamiento del texto, los topes y el formato.
//! Lo comparten `linux/read.rs` y `windows.rs` (#131).

use crate::exec::ToolOutput;
use crate::tools::done;
use dayana_common::db::Outcome;
use dayana_common::is_control_or_bidi;
use std::collections::BinaryHeap;
use std::fmt::Display;
use std::io::Read;
use std::path::Path;

/// Lo más que se lee de un archivo.
pub(super) const READ_CAP: usize = 8 * 1024;
/// Entradas que muestra `list`.
const LIST_CAP: usize = 200;
/// Entradas que miran `search`, `list` y `copy` como mucho: `~` o una carpeta pueden tener millones.
pub(super) const MAX_VISITED: usize = 10_000;

pub(super) const CHANGED: &str = "la ruta cambió o es protegida; no se hizo nada. Vuelve a pedirlo";
pub(super) const NOT_TEXT: &str = "no es texto (UTF-8 sin bytes nulos); no se leyó";

/// Por qué [`read_text`] no dio texto: el adjunto (PN4a) distingue un fallo de E/S de un archivo
/// que no es texto.
#[derive(Debug)]
pub(super) enum TextError {
    Io(std::io::Error),
    /// No es UTF-8 o lleva NUL.
    NotText,
}

/// El texto de un archivo ya abierto y comprobado, que mide `size` según el sistema, hasta
/// [`READ_CAP`]: lo comparten `read` y el adjunto de texto (PN4a). Un byte más que el tope para saber
/// si queda algo aunque el tamaño diga 0 (procfs) o esté desfasado (un log que crece).
pub(super) fn read_text(file: impl Read, size: i64) -> Result<String, TextError> {
    let mut buf = Vec::with_capacity(READ_CAP + 1);
    file.take(READ_CAP as u64 + 1)
        .read_to_end(&mut buf)
        .map_err(TextError::Io)?;
    // Con "" el modelo entiende que el archivo no existe.
    if buf.is_empty() {
        return Ok("(archivo vacío)".to_owned());
    }
    let more = buf.len() > READ_CAP;
    buf.truncate(READ_CAP);
    let len = match std::str::from_utf8(&buf) {
        Ok(_) => buf.len(),
        // El tope cortó un carácter y quedan datos: se deja fuera entero.
        Err(e) if more && e.error_len().is_none() => e.valid_up_to(),
        Err(_) => return Err(TextError::NotText),
    };
    buf.truncate(len);
    let mut text = String::from_utf8(buf).map_err(|_| TextError::NotText)?;
    if text.contains('\0') {
        return Err(TextError::NotText);
    }
    if more {
        text.push_str(&tail(size, len));
    }
    Ok(text)
}

/// La cola de un `read` cortado por el tope, con `kept` bytes mostrados de un archivo que el sistema
/// dice que mide `size`.
pub(super) fn tail(size: i64, kept: usize) -> String {
    // Se leyó un byte más allá del tope: un tamaño que no llega ahí está desfasado.
    if size <= READ_CAP as i64 {
        return "\n(quedan más datos sin leer)".to_owned();
    }
    let rest = size.saturating_sub(kept as i64);
    let verb = if rest == 1 { "queda" } else { "quedan" };
    format!("\n({verb} {} sin leer)", bytes(rest))
}

/// Las entradas de un `list`: las primeras [`LIST_CAP`] por orden sin guardarlas todas (una carpeta
/// puede tener millones), contando como mucho [`MAX_VISITED`].
pub(super) struct Listing<T> {
    first: BinaryHeap<T>,
    total: usize,
    capped: bool,
}

impl<T: Ord> Listing<T> {
    pub(super) fn new() -> Self {
        Listing {
            first: BinaryHeap::new(),
            total: 0,
            capped: false,
        }
    }

    /// `false`: ya se contaron [`MAX_VISITED`]; no hay que mirar más.
    pub(super) fn push(&mut self, entry: T) -> bool {
        if self.total == MAX_VISITED {
            self.capped = true;
            return false;
        }
        self.total += 1;
        self.first.push(entry);
        if self.first.len() > LIST_CAP {
            self.first.pop();
        }
        true
    }

    /// Lo que recibe el modelo, con `line` para cada entrada mostrada.
    pub(super) fn render(self, line: impl FnMut(&T) -> String) -> String {
        let first = self.first.into_sorted_vec();
        let hidden = self.total - first.len();
        let mut lines: Vec<String> = first.iter().map(line).collect();
        if self.capped {
            lines.push(format!(
                "(+{hidden} más como mínimo: se dejó de contar a las {MAX_VISITED} entradas)"
            ));
        } else if hidden > 0 {
            lines.push(format!("(+{hidden} más)"));
        }
        if lines.is_empty() {
            lines.push("la carpeta está vacía".to_owned());
        }
        lines.join("\n")
    }
}

/// Un fallo de E/S: el detalle, al registro; al modelo, `text`, sin `errno` ni rutas.
pub(super) fn io_fail<E: Display>(path: &Path, text: &'static str) -> impl FnOnce(E) -> ToolOutput {
    move |e| {
        tracing::warn!(?path, error = %e, "fs: {text}");
        done(Outcome::Error, text)
    }
}

/// Un nombre de archivo para el modelo: el control y el bidi engañan al mostrarse (U+FFFD).
pub(super) fn clean(text: &str) -> String {
    text.chars()
        .map(|c| if is_control_or_bidi(c) { '\u{FFFD}' } else { c })
        .collect()
}

pub(super) fn bytes(n: i64) -> String {
    if n == 1 {
        "1 byte".to_owned()
    } else {
        format!("{n} bytes")
    }
}
