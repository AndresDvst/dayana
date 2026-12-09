//! #110 (RF-02, RF-03; W2-T3): el botón «Grabar "Dayana"» de Ajustes, sin Slint. Lanza
//! `dayana.exe --record-wake` como proceso hijo (el lanzamiento real va detrás de [`WakeLauncher`]),
//! enseña su progreso y su resultado, y deja reintentar. Es opcional: Dayana funciona sin grabar (#146).
//! Aquí no hay audio: del hijo solo llegan sus líneas de texto y su salida.

use std::io;

/// Lo más que se enseña de una línea o de un motivo.
const MAX_SHOWN: usize = 400;

/// Qué ve el botón.
pub const WAKE_BUTTON_LABEL: &str = "Grabar \"Dayana\"";
/// El nombre para Narrador (RNF-04).
pub const WAKE_BUTTON_NAME: &str = "Grabar tu voz diciendo «Dayana» (opcional)";
/// Lo que se dice mientras graba.
pub const WAKE_RECORDING: &str = "Grabando: sigue las indicaciones y di «Dayana» cuando cuente 1.";
pub const WAKE_DONE: &str = "Listo: tomas guardadas. Reinicia Dayana para que las use.";
pub const WAKE_NO_MIC: &str = "No se pudo usar el micrófono. Comprueba que no está en silencio y que Windows deja usarlo a las apps de escritorio.";
pub const WAKE_NO_VOICE: &str =
    "No se oyó bien tu voz en tres intentos y no se guardó nada. Prueba más cerca y sin ruido.";
pub const WAKE_ELEVATED: &str = "Las grabaciones serían de Administradores y la voz no arrancaría. Abre Dayana sin «ejecutar como administrador».";
pub const WAKE_LAUNCH_FAILED: &str =
    "No se pudo iniciar la grabación. Comprueba que Dayana está bien instalada.";
pub const WAKE_FAILED: &str = "La grabación falló:";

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
    launcher: Box<dyn WakeLauncher>,
    /// `Some` mientras hay una grabación en marcha; al soltarlo, el hijo se corta.
    run: Option<Box<dyn WakeRun>>,
    status: String,
}

impl WakeRecordUi {
    #[must_use]
    pub fn new(launcher: Box<dyn WakeLauncher>) -> WakeRecordUi {
        WakeRecordUi {
            launcher,
            run: None,
            status: String::new(),
        }
    }

    /// Pulsar el botón. `true` si lanzó una grabación; `false` si ya había una en marcha o no pudo.
    pub fn press(&mut self) -> bool {
        if self.run.is_some() {
            return false;
        }
        match self.launcher.start() {
            Ok(run) => {
                self.run = Some(run);
                self.status = WAKE_RECORDING.to_owned();
                true
            }
            Err(e) => {
                // El motivo (con rutas) solo al registro; a la pantalla, una frase.
                crate::diag!("dayana-win-ui: no se pudo lanzar la grabación ({e})");
                self.status = WAKE_LAUNCH_FAILED.to_owned();
                false
            }
        }
    }

    /// Mirar al hijo. `true` si lo que se ve cambió y hay que repintar.
    pub fn poll(&mut self) -> bool {
        let Some(run) = self.run.as_mut() else {
            return false;
        };
        match run.poll() {
            WakeTick::Running { line } => {
                let shown = line.map(|l| clean(&l)).filter(|l| !l.is_empty());
                match shown {
                    Some(shown) => {
                        self.status = shown;
                        true
                    }
                    None => false,
                }
            }
            WakeTick::Done(exit) => {
                self.run = None;
                self.status = if exit.success {
                    WAKE_DONE.to_owned()
                } else {
                    failure_note(&exit.error)
                };
                true
            }
        }
    }

    /// El botón se puede pulsar (no hay otra grabación en marcha).
    #[must_use]
    pub fn button_enabled(&self) -> bool {
        self.run.is_none()
    }

    /// La línea de estado, de una sola línea y sin caracteres de control.
    #[must_use]
    pub fn status(&self) -> String {
        self.status.clone()
    }

    /// El nombre accesible de la línea de estado.
    #[must_use]
    pub fn status_name(&self) -> String {
        format!("Estado de la grabación: {}", self.status)
    }
}

/// La frase para el usuario a partir del stderr del hijo (acotada y sin control).
#[must_use]
pub fn failure_note(stderr: &str) -> String {
    // Los textos del hijo (`dayana --record-wake`) que tienen frase propia.
    if stderr.contains("Administradores") {
        return WAKE_ELEVATED.to_owned();
    }
    if stderr.contains("no salió en") {
        return WAKE_NO_VOICE.to_owned();
    }
    if stderr.contains("micrófono") {
        return WAKE_NO_MIC.to_owned();
    }
    let reason = clean(stderr);
    let reason = reason.strip_prefix("dayana: ").unwrap_or(&reason);
    if reason.is_empty() {
        return WAKE_FAILED.to_owned();
    }
    cap(&format!("{WAKE_FAILED} {reason}"))
}

/// Una sola línea: sin secuencias ANSI, sin control ni marcas bidi, con los espacios juntos y acotada.
fn clean(text: &str) -> String {
    let mut plain = String::with_capacity(text.len().min(2 * MAX_SHOWN));
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            if chars.next_if_eq(&'[').is_some() {
                // Una secuencia CSI acaba en un byte de 0x40 a 0x7e.
                for n in chars.by_ref() {
                    if ('\u{40}'..='\u{7e}').contains(&n) {
                        break;
                    }
                }
            }
        } else if matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{061c}')
        {
            // Marcas invisibles o de dirección: se quitan.
        } else if c.is_control() {
            plain.push(' ');
        } else {
            plain.push(c);
        }
        // Lo que sobra de un texto enorme no se recorre.
        if plain.len() > 8 * MAX_SHOWN {
            break;
        }
    }
    cap(&plain.split_whitespace().collect::<Vec<_>>().join(" "))
}

fn cap(text: &str) -> String {
    if text.chars().count() <= MAX_SHOWN {
        return text.to_owned();
    }
    let mut short: String = text.chars().take(MAX_SHOWN - 1).collect();
    short.push('…');
    short
}
