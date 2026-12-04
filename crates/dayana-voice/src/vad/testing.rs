//! Ayudas de las pruebas del VAD.

#![allow(clippy::unwrap_used, clippy::expect_used)] // en pruebas, un fallo de preparación aborta con mensaje

use std::fs;
#[cfg(unix)]
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::PathBuf;

use super::VadError;

// sha256 de «abc» (vector de FIPS 180-2).
pub(super) const ABC_SHA: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

/// Directorio temporal propio, borrado al terminar.
pub(super) struct TempDir(pub(super) PathBuf);
impl TempDir {
    pub(super) fn new(tag: &str) -> TempDir {
        let dir = std::env::temp_dir().join(format!("dayana-vad-{tag}-{}", std::process::id()));
        fs::remove_dir_all(&dir).ok();
        fs::create_dir_all(&dir).unwrap();
        TempDir(dir)
    }

    /// Archivo `name` con `content` y el modo dado (el `umask` no lo recorta: se fija a mano). En
    /// Windows no hay modo y se ignora.
    pub(super) fn file(&self, name: &str, content: &[u8], mode: u32) -> PathBuf {
        let p = self.0.join(name);
        fs::write(&p, content).unwrap();
        #[cfg(unix)]
        fs::set_permissions(&p, fs::Permissions::from_mode(mode)).unwrap();
        #[cfg(not(unix))]
        let _ = mode;
        p
    }

    #[cfg(unix)]
    pub(super) fn uid(&self) -> u32 {
        fs::metadata(&self.0).unwrap().uid()
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).ok();
    }
}

pub(super) fn is_model_err<T: std::fmt::Debug>(r: Result<T, VadError>) -> bool {
    matches!(r, Err(VadError::Model(_)))
}

pub(super) fn is_lib_err<T: std::fmt::Debug>(r: Result<T, VadError>) -> bool {
    matches!(r, Err(VadError::Library(_)))
}
