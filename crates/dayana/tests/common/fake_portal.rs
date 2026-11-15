//! Doble de prueba de `ScreenshotPortal` (F5-U06): al llamarlo deja un archivo en un `TempDir` y
//! devuelve su URI `file://`, como haría xdg-desktop-portal. Nunca toca D-Bus.
#![allow(dead_code)] // cada archivo de pruebas usa solo una parte
#![allow(clippy::expect_used)] // en pruebas, un fallo de preparación debe abortar con mensaje

use std::fs;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use dayana::tools::desktop::{PortalError, ScreenshotPortal};

#[derive(Debug)]
pub struct FakePortal {
    dir: PathBuf,
    /// `None`: el usuario no concede la captura (`response ≠ 0`).
    bytes: Option<Vec<u8>>,
    calls: AtomicUsize,
}

impl FakePortal {
    /// Deja `bytes` en `dir` en cada llamada.
    pub fn saving(dir: &Path, bytes: &[u8]) -> Arc<FakePortal> {
        Arc::new(FakePortal {
            dir: dir.to_path_buf(),
            bytes: Some(bytes.to_vec()),
            calls: AtomicUsize::new(0),
        })
    }

    pub fn denying(dir: &Path) -> Arc<FakePortal> {
        Arc::new(FakePortal {
            dir: dir.to_path_buf(),
            bytes: None,
            calls: AtomicUsize::new(0),
        })
    }

    pub fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }

    /// Con espacio y tilde a propósito: la URI va codificada y hay que decodificarla.
    pub fn file(&self) -> PathBuf {
        self.dir.join("Captura de pantalla ó.png")
    }
}

impl ScreenshotPortal for FakePortal {
    fn screenshot(&self) -> Pin<Box<dyn Future<Output = Result<String, PortalError>> + Send + '_>> {
        Box::pin(async move {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let Some(bytes) = &self.bytes else {
                return Err(PortalError::Denied);
            };
            fs::write(self.file(), bytes).expect("escribir la captura");
            Ok(reqwest::Url::from_file_path(self.file())
                .expect("ruta absoluta")
                .to_string())
        })
    }
}
