//! Piezas comunes y puras de Meet en Windows (W-12a, tanda A; RF-07.13, RF-06.5, ADR-69): qué se captura
//! para «Otros» (la app o todo el sistema), el aviso de que se graba todo el sonido y el aviso de OneDrive.
//! No lleva `cfg`: se prueba también en Linux.

use std::io;
use std::path::{Component, Path};

use dayana_common::fsutil::{FileAccess, write_atomic};

/// Qué se captura para el canal «Otros».
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OthersScope {
    /// Solo el audio de esta app (por PID).
    App(u32),
    /// Todo el sonido del equipo.
    WholeSystem,
}

/// La fuente abierta para «Otros» y lo que realmente abarca.
pub struct OpenedOthers<S> {
    pub source: S,
    pub scope: OthersScope,
}

/// Texto para la isla y la voz cuando se graba todo el sistema.
pub const WHOLE_SYSTEM_TEXT: &str = "No grabo solo la reunión: grabo todo el sonido del equipo";
/// Texto de la primera reunión guardada bajo OneDrive.
pub const ONEDRIVE_TEXT: &str =
    "Tus reuniones se guardan en una carpeta de OneDrive: se suben a la nube";

/// Con un PID válido (> 0) intenta `open_app`; si falla, o no hay PID, `open_system`.
/// El error de `open_app` no se traga: se registra con `tracing::warn!`, sin el PID ni títulos.
pub fn open_others<S>(
    pid: Option<u32>,
    open_app: impl FnOnce(u32) -> io::Result<S>,
    open_system: impl FnOnce() -> io::Result<S>,
) -> io::Result<OpenedOthers<S>> {
    if let Some(pid) = pid.filter(|p| *p > 0) {
        match open_app(pid) {
            Ok(source) => {
                return Ok(OpenedOthers {
                    source,
                    scope: OthersScope::App(pid),
                });
            }
            Err(e) => {
                tracing::warn!("Meet: no se pudo capturar solo la app, se usa todo el sistema: {e}")
            }
        }
    }
    Ok(OpenedOthers {
        source: open_system()?,
        scope: OthersScope::WholeSystem,
    })
}

/// Aviso para la isla y la voz cuando se graba todo el sistema; `None` con una sola app.
#[must_use]
pub fn scope_notice(scope: OthersScope) -> Option<&'static str> {
    match scope {
        OthersScope::WholeSystem => Some(WHOLE_SYSTEM_TEXT),
        OthersScope::App(_) => None,
    }
}

/// Verdadero si algún componente de la ruta empieza por «OneDrive», sin distinguir mayúsculas
/// (`OneDrive`, `OneDrive - Empresa`…).
// shortcut: heurística por nombre de carpeta; no mira el registro de OneDrive, mejorarlo si da falsos negativos.
#[must_use]
pub fn under_onedrive(dir: &Path) -> bool {
    const PREFIX: &[u8] = b"onedrive";
    dir.components().any(|c| match c {
        Component::Normal(name) => name
            .to_string_lossy()
            .as_bytes()
            .get(..PREFIX.len())
            .is_some_and(|head| head.eq_ignore_ascii_case(PREFIX)),
        _ => false,
    })
}

/// `Ok(true)` solo la primera vez que `dir` está bajo OneDrive: entonces crea `marker`
/// con `write_atomic(…, FileAccess::Private)`. Si no se puede crear, `Err` (quien llama avisa igual y lo
/// registra; nunca se traga).
pub fn take_onedrive_notice(marker: &Path, dir: &Path) -> io::Result<bool> {
    if !under_onedrive(dir) {
        return Ok(false);
    }
    // `symlink_metadata`: un enlace colgante también cuenta como marcador; otro error de E/S sale.
    match marker.symlink_metadata() {
        Ok(_) => return Ok(false),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    write_atomic(marker, b"", FileAccess::Private, |_| Ok(()))?;
    Ok(true)
}

#[cfg(test)]
#[path = "meet_win_tests.rs"]
mod tests;
