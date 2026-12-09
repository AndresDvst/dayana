//! #110 (RF-02, RF-03; W2-T3): el botón «Grabar "Dayana"» de Ajustes, sin Slint. Lanza
//! `dayana.exe --record-wake` como proceso hijo (el lanzamiento real va detrás de [`WakeLauncher`]),
//! enseña su progreso y su resultado, y deja reintentar. Es opcional: Dayana funciona sin grabar (#146).
//! Aquí no hay audio: del hijo solo llegan sus líneas de texto y su salida.
//!
//! ESQUELETO de la fase RED: devuelve valores incorrectos a propósito; la GREEN lo implementa.

use std::io;

/// Qué ve el botón.
pub const WAKE_BUTTON_LABEL: &str = "Grabar \"Dayana\"";
/// El nombre para Narrador (RNF-04).
pub const WAKE_BUTTON_NAME: &str = "";
/// Prefijo del estado mientras graba.
pub const WAKE_RECORDING: &str = "";
pub const WAKE_DONE: &str = "";
pub const WAKE_NO_MIC: &str = "";
pub const WAKE_NO_VOICE: &str = "";
pub const WAKE_ELEVATED: &str = "";
pub const WAKE_LAUNCH_FAILED: &str = "";
pub const WAKE_FAILED: &str = "";

/// Cómo terminó el hijo. `error` es su stderr (sin audio, sin rutas).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WakeExit {
    pub success: bool,
    pub error: String,
}

/// Lo que se sabe del hijo en cada vistazo.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WakeTick {
    /// Sigue grabando; `line` es la última línea nueva de su stdout, si hay.
    Running {
        line: Option<String>,
    },
    Done(WakeExit),
}

/// Un hijo en marcha. Mirarlo no bloquea.
pub trait WakeRun {
    fn poll(&mut self) -> WakeTick;
}

/// Quien lanza el hijo. En producción, `dayana.exe --record-wake` sin consola; en las pruebas, un doble
/// que nunca abre el micrófono.
pub trait WakeLauncher {
    fn start(&mut self) -> io::Result<Box<dyn WakeRun>>;
}

/// El estado del botón y de su línea de estado.
pub struct WakeRecordUi {
    _launcher: Box<dyn WakeLauncher>,
}

impl WakeRecordUi {
    #[must_use]
    pub fn new(launcher: Box<dyn WakeLauncher>) -> WakeRecordUi {
        WakeRecordUi {
            _launcher: launcher,
        }
    }

    /// Pulsar el botón. `true` si lanzó una grabación; `false` si ya había una en marcha o no pudo.
    pub fn press(&mut self) -> bool {
        false
    }

    /// Mirar al hijo. `true` si lo que se ve cambió y hay que repintar.
    pub fn poll(&mut self) -> bool {
        false
    }

    /// El botón se puede pulsar (no hay otra grabación en marcha).
    #[must_use]
    pub fn button_enabled(&self) -> bool {
        false
    }

    /// La línea de estado, de una sola línea y sin caracteres de control.
    #[must_use]
    pub fn status(&self) -> String {
        String::new()
    }

    /// El nombre accesible de la línea de estado.
    #[must_use]
    pub fn status_name(&self) -> String {
        String::new()
    }
}

/// La frase para el usuario a partir del stderr del hijo (acotada y sin control).
#[must_use]
pub fn failure_note(_stderr: &str) -> String {
    String::new()
}
