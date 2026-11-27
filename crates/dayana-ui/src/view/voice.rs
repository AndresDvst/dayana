//! Las partes puras de la pestaña Voz de Ajustes (MB-06, ADR-42, RF-06.7): las voces instaladas,
//! los rangos de los `SpinRow` y qué se guarda de `[voice]`, sin GTK.

use std::path::Path;

use dayana_common::config::{
    DEFAULT_WAKE_THRESHOLD, LENGTH_SCALE_RANGE, NOISE_SCALE_RANGE, NOISE_W_RANGE, VoiceConfig,
    WAKE_THRESHOLD_RANGE, is_voice_name,
};

use super::SettingsSnapshot;

/// Lo que se ve en la carpeta de voces.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct VoiceScan {
    /// Las voces completas, ordenadas (ver [`installed_voices`]).
    pub voices: Vec<String>,
    /// Por qué no se pudo listar la carpeta, sin la ruta; `None` si se listó o no existe (sin
    /// voces descargadas no hay carpeta, y no es un fallo).
    pub error: Option<&'static str>,
    /// Entradas de la carpeta que no se pudieron leer: no se sabe si eran voces.
    pub unreadable: usize,
}

impl VoiceScan {
    /// El aviso para la pestaña Voz, si algo no se pudo leer.
    pub fn note(&self) -> Option<String> {
        if let Some(why) = self.error {
            return Some(format!(
                "No se pudo leer la carpeta de voces ({why}): solo se muestra la configurada."
            ));
        }
        match self.unreadable {
            0 => None,
            1 => Some("1 entrada de la carpeta de voces no se pudo leer y no se muestra.".into()),
            n => Some(format!(
                "{n} entradas de la carpeta de voces no se pudieron leer y no se muestran."
            )),
        }
    }
}

/// Las voces de Piper de `dir` y lo que no se pudo leer. Un `X.onnx` cuenta si es un archivo
/// normal y no vacío (sin seguir enlaces: un enlace, roto o no, no cuenta), `X` cumple
/// [`is_voice_name`] y al lado hay un `X.onnx.json` también normal. Un `.part` a medio bajar no
/// termina en «.onnx» y no cuenta.
pub fn scan_voices(dir: &Path) -> VoiceScan {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return VoiceScan::default(),
        Err(e) => {
            return VoiceScan {
                error: Some(io_why(&e)),
                ..VoiceScan::default()
            };
        }
    };
    let mut scan = VoiceScan::default();
    for entry in entries {
        let Ok(entry) = entry else {
            scan.unreadable += 1;
            continue;
        };
        // Un nombre que no es UTF-8 tampoco cumple `is_voice_name`: no es una voz.
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        let Some(stem) = name.strip_suffix(".onnx") else {
            continue;
        };
        let model = std::fs::symlink_metadata(entry.path());
        let json = std::fs::symlink_metadata(dir.join(format!("{stem}.onnx.json")));
        if is_voice_name(stem)
            && model.is_ok_and(|m| m.is_file() && m.len() > 0)
            && json.is_ok_and(|m| m.is_file())
        {
            scan.voices.push(stem.to_owned());
        }
    }
    scan.voices.sort();
    scan
}

/// Solo los nombres de [`scan_voices`]: una carpeta que no existe o no se lee da `vec![]`.
pub fn installed_voices(dir: &Path) -> Vec<String> {
    scan_voices(dir).voices
}

/// El motivo de un fallo de lectura, en palabras y sin la ruta.
fn io_why(e: &std::io::Error) -> &'static str {
    match e.kind() {
        std::io::ErrorKind::PermissionDenied => "sin permiso",
        std::io::ErrorKind::NotADirectory => "no es una carpeta",
        _ => "error de lectura",
    }
}

/// El rango y el paso de un `SpinRow` de la pestaña Voz.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Spin {
    /// El mínimo, el de su rango de `dayana-common`.
    pub min: f64,
    /// El máximo, el de su rango de `dayana-common`.
    pub max: f64,
    /// Lo que suben o bajan los botones + y −.
    pub step: f64,
}

const fn spin(range: &std::ops::RangeInclusive<f32>, step: f64) -> Spin {
    Spin {
        min: *range.start() as f64,
        max: *range.end() as f64,
        step,
    }
}

/// Velocidad de Piper (`length_scale`).
pub const LENGTH_SPIN: Spin = spin(&LENGTH_SCALE_RANGE, 0.05);
/// Expresividad de Piper (`noise_scale`).
pub const NOISE_SPIN: Spin = spin(&NOISE_SCALE_RANGE, 0.05);
/// Variación del ritmo de Piper (`noise_w`).
pub const NOISE_W_SPIN: Spin = spin(&NOISE_W_RANGE, 0.05);
/// Sensibilidad de «Dayana»: 1 − el umbral (`wake_threshold`, 0,30–0,95), en 2 decimales exactos
/// (`1.0 - 0.95_f32` no da 0,05 justo); una prueba lo ata a [`WAKE_THRESHOLD_RANGE`].
pub const SENSITIVITY_SPIN: Spin = Spin {
    min: 0.05,
    max: 0.70,
    step: 0.01,
};

/// Los decimales que enseñan los 4 `SpinRow`.
pub const SPIN_DIGITS: u32 = 2;

/// Lo mostrado y lo cargado (redondeado a [`SPIN_DIGITS`]) son lo mismo si difieren menos que
/// esto: solo absorbe el redondeo f32/f64; un 0,01 tecleado ya es un cambio.
pub const UNTOUCHED_TOLERANCE: f64 = 0.005;

// shortcut: valores de serie fijos de Piper (1,0/0,667/0,8; el umbral sale de DEFAULT_WAKE_THRESHOLD); cada voz trae los suyos en su .onnx.json; leerlos de ahí si se quiere mostrar el valor real de la voz elegida
/// Lo que muestran velocidad, expresividad y variación si `config.toml` no pone nada.
pub const SPEECH_DEFAULT: (f64, f64, f64) = (1.0, 0.667, 0.8);
/// Lo que muestra el umbral si `config.toml` no pone nada: el del demonio.
pub const WAKE_THRESHOLD_DEFAULT: f64 = DEFAULT_WAKE_THRESHOLD as f64;

/// Lo que va a `with_speech`, parámetro a parámetro ([`param_to_save`]).
pub fn speech_to_save(
    read: (Option<f32>, Option<f32>, Option<f32>),
    shown: (f64, f64, f64),
) -> (Option<f32>, Option<f32>, Option<f32>) {
    let (l, n, w) = SPEECH_DEFAULT;
    (
        param_to_save(read.0, shown.0, l),
        param_to_save(read.1, shown.1, n),
        param_to_save(read.2, shown.2, w),
    )
}

/// Lo que pide ▶ «Escuchar» a `PreviewVoice` (MB-07c): la voz y los valores de la pestaña, estén
/// o no guardados, tal cual y en el orden de la llamada (length, noise_scale, noise_w). Lo que no
/// sirva lo rechaza el demonio con `InvalidArgs`, que la ventana dice con su texto fijo.
pub fn preview_args(voice: &str, shown: (f64, f64, f64)) -> (String, f64, f64, f64) {
    (voice.to_owned(), shown.0, shown.1, shown.2)
}

/// Los textos fijos de [`preview_error_text`]: ocupado, voz o valores no válidos, y el resto.
const PREVIEW_ERRORS: [&str; 3] = [
    "Ahora no puedo: estoy hablando, en una reunión o con el micrófono sin audio.",
    "Esa voz o esos valores no son válidos.",
    "No se pudo reproducir la muestra.",
];

/// El aviso de un `PreviewVoice` que falló, con un texto fijo: nunca repite el del demonio.
pub fn preview_error_text(result: &zbus::Result<()>) -> Option<&'static str> {
    use zbus::fdo::Error as Fdo;
    let Err(e) = result else {
        return None;
    };
    Some(match Fdo::from(e.clone()) {
        Fdo::LimitsExceeded(_) => PREVIEW_ERRORS[0],
        Fdo::InvalidArgs(_) => PREVIEW_ERRORS[1],
        _ => PREVIEW_ERRORS[2],
    })
}

/// Si el aviso que se ve es el de una muestra que falló: una que va bien lo borra, pero no toca
/// los de Guardar o Aplicar, que comparten el mismo sitio.
pub fn is_preview_error(shown: &str) -> bool {
    PREVIEW_ERRORS.contains(&shown)
}

/// Lo que enseña el control de sensibilidad para un umbral leído (o el de serie).
pub fn sensitivity_shown(threshold: Option<f32>) -> f64 {
    on_screen(1.0 - threshold.map_or(WAKE_THRESHOLD_DEFAULT, f64::from))
}

/// Lo que va a `with_wake_threshold`: `shown` es la sensibilidad del control. Sin tocar, `read`
/// tal cual; si no, `1 − shown`. `read` ya pasó por [`clamp_threshold`].
pub fn threshold_to_save(read: Option<f32>, shown: f64) -> Option<f32> {
    if (shown - sensitivity_shown(read)).abs() < UNTOUCHED_TOLERANCE {
        read
    } else {
        // Del rango acotado del control, a 2 decimales: cabe en f32 sin más que el redondeo.
        Some(on_screen(1.0 - shown) as f32)
    }
}

/// Por debajo de esta sensibilidad (umbral por encima de 0,65) avisa.
const LOW_SENSITIVITY: f64 = 0.35;

/// El aviso bajo el control si la sensibilidad es tan baja que cuesta activarla.
pub fn sensitivity_note(shown: f64) -> Option<&'static str> {
    (shown < LOW_SENSITIVITY - UNTOUCHED_TOLERANCE)
        .then_some("Con tan poca sensibilidad a muchas voces les cuesta activarla")
}

/// Lo que enseña un `SpinRow` con [`SPIN_DIGITS`] decimales.
fn on_screen(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

/// Sin tocar (lo mostrado es lo que el control enseñaba al cargar: lo leído, o `default` si no
/// había nada, redondeado), `read` tal cual; si no, lo que se ve.
fn param_to_save(read: Option<f32>, shown: f64, default: f64) -> Option<f32> {
    let base = on_screen(read.map_or(default, f64::from));
    if (shown - base).abs() < UNTOUCHED_TOLERANCE {
        read
    } else {
        // De un `SpinRow` acotado a un rango de 2 decimales: cabe en f32 sin más que el redondeo.
        Some(on_screen(shown) as f32)
    }
}

/// Un umbral leído fuera de [`WAKE_THRESHOLD_RANGE`] (serde solo pide que sea finito) pasa al más
/// cercano, que es lo que el control puede enseñar y lo que se guardará, con el aviso.
pub fn clamp_threshold(read: Option<f32>) -> (Option<f32>, Option<String>) {
    let (low, high) = (*WAKE_THRESHOLD_RANGE.start(), *WAKE_THRESHOLD_RANGE.end());
    match read {
        Some(t) if !WAKE_THRESHOLD_RANGE.contains(&t) => {
            let near = t.clamp(low, high);
            let note = format!(
                "El umbral de config.toml ({}) está fuera de {}–{}: se guardará {} (sensibilidad {}).",
                comma(t),
                comma(low),
                comma(high),
                comma(near),
                comma(1.0 - near)
            );
            (Some(near), Some(note))
        }
        _ => (read, None),
    }
}

/// `0,30` en vez de `0.3`.
fn comma(v: f32) -> String {
    format!("{v:.2}").replace('.', ",")
}

/// Qué campo de la pestaña Voz no es válido; el `Display` es el texto para el usuario.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum VoiceFieldError {
    #[error("la voz elegida no es válida")]
    Voice,
    #[error("la velocidad no es válida")]
    Speed,
    #[error("la expresividad no es válida")]
    Expressiveness,
    #[error("la variación no es válida")]
    Variation,
    #[error("la sensibilidad de «Dayana» no es válida")]
    Sensitivity,
}

/// La `[voice]` que se escribe: la releída justo antes (`fresh`; si no se pudo releer, la de
/// pantalla, `screen`) con encima solo los campos que el usuario cambió (`now` frente a
/// `loaded`). Lo que otro cambió en el archivo y aquí no se tocó se queda.
pub fn apply_voice_tab(
    fresh: Option<VoiceConfig>,
    screen: &VoiceConfig,
    loaded: &SettingsSnapshot,
    now: &SettingsSnapshot,
) -> Result<VoiceConfig, VoiceFieldError> {
    use VoiceFieldError as E;
    let mut v = fresh.unwrap_or_else(|| screen.clone());
    if now.stt != loaded.stt {
        v.stt = now.stt;
    }
    if now.piper_voice != loaded.piper_voice {
        v = v.with_piper_voice(&now.piper_voice).map_err(|_| E::Voice)?;
    }
    if now.length_scale != loaded.length_scale {
        let (n, w) = (v.noise_scale(), v.noise_w());
        v = v
            .with_speech(now.length_scale, n, w)
            .map_err(|_| E::Speed)?;
    }
    if now.noise_scale != loaded.noise_scale {
        let (l, w) = (v.length_scale(), v.noise_w());
        v = v
            .with_speech(l, now.noise_scale, w)
            .map_err(|_| E::Expressiveness)?;
    }
    if now.noise_w != loaded.noise_w {
        let (l, n) = (v.length_scale(), v.noise_scale());
        v = v.with_speech(l, n, now.noise_w).map_err(|_| E::Variation)?;
    }
    if now.wake_threshold != loaded.wake_threshold {
        v = v
            .with_wake_threshold(now.wake_threshold)
            .map_err(|_| E::Sensitivity)?;
    }
    Ok(v)
}

/// Una voz del catálogo, `(clave, etiqueta, bytes)`, como la da `VoiceCatalog` (MB-09).
pub type CatalogVoice = (String, String, u64);

/// Las voces del catálogo que se ofrecen: sin las instaladas ni las claves que no cumplen
/// [`is_voice_name`] (el catálogo viene de fuera), en el mismo orden y con el mismo tamaño.
pub fn catalog_rows(catalog: &[CatalogVoice], installed: &[String]) -> Vec<CatalogVoice> {
    catalog
        .iter()
        .filter(|(key, _, _)| is_voice_name(key) && !installed.contains(key))
        .cloned()
        .collect()
}

/// El aviso tras un catálogo que llegó bien, según sus voces (`total`) y las filas que se ofrecen
/// (`shown`, tras [`catalog_rows`]): vacío no es lo mismo que «todo instalado o descartado».
pub fn catalog_notice(total: usize, shown: usize) -> Option<&'static str> {
    match (total, shown) {
        (0, _) => Some("El catálogo no trae voces."),
        (_, 0) => Some("No hay voces nuevas para descargar."),
        _ => None,
    }
}

/// «63,2 MB» (megas de 10^6, con un decimal y coma) o «512 bytes» por debajo de un mega.
pub fn size_text(bytes: u64) -> String {
    if bytes < 1_000_000 {
        return format!("{bytes} bytes");
    }
    // En décimas de mega, redondeadas; en u128 para que `u64::MAX` no desborde.
    let tenths = (u128::from(bytes) + 50_000) / 100_000;
    format!("{},{} MB", tenths / 10, tenths % 10)
}

/// Si «Eliminar» está activo para `selected`: una voz instalada que no es la configurada, sin
/// otra operación en curso.
pub fn delete_enabled(selected: &str, configured: &str, installed: &[String], busy: bool) -> bool {
    !busy
        && !selected.is_empty()
        && selected != configured
        && installed.iter().any(|v| v == selected)
}

/// El error de una llamada como `fdo::Error`; `None` si fue bien.
fn fdo_of<T>(result: &zbus::Result<T>) -> Option<zbus::fdo::Error> {
    result
        .as_ref()
        .err()
        .map(|e| zbus::fdo::Error::from(e.clone()))
}

/// Textos fijos de un `VoiceCatalog` que falló, nunca el del demonio.
pub fn catalog_error_text(result: &zbus::Result<Vec<CatalogVoice>>) -> Option<&'static str> {
    use zbus::fdo::Error as Fdo;
    Some(match fdo_of(result)? {
        Fdo::LimitsExceeded(_) => "Ya hay una búsqueda en curso; espera un momento.",
        Fdo::NoReply(_) | Fdo::Timeout(_) => "El catálogo tardó demasiado; inténtalo otra vez.",
        _ => "No se pudo consultar el catálogo; revisa la conexión.",
    })
}

/// Textos fijos de un `DownloadVoice` que falló, nunca el del demonio.
pub fn download_error_text(result: &zbus::Result<()>) -> Option<&'static str> {
    use zbus::fdo::Error as Fdo;
    Some(match fdo_of(result)? {
        Fdo::LimitsExceeded(_) => {
            "Ahora no puedo descargar: hay otra descarga en curso o Dayana está ocupada."
        }
        Fdo::InvalidArgs(_) => "Esa voz no es válida.",
        Fdo::NoReply(_) | Fdo::Timeout(_) => {
            "Dayana no contestó a tiempo; puede que la descarga siga."
        }
        _ => "No se pudo descargar la voz.",
    })
}

/// Textos fijos de un `DeleteVoice` que falló, nunca el del demonio.
pub fn delete_error_text(result: &zbus::Result<()>) -> Option<&'static str> {
    use zbus::fdo::Error as Fdo;
    Some(match fdo_of(result)? {
        Fdo::LimitsExceeded(_) => "Ahora no puedo borrar: Dayana está ocupada.",
        Fdo::InvalidArgs(_) => "Esa voz no es válida.",
        Fdo::NoReply(_) | Fdo::Timeout(_) => {
            "Dayana no contestó a tiempo; puede que sí se haya borrado."
        }
        _ => "No se pudo borrar la voz.",
    })
}

/// Estado de la confirmación de borrar (MB-09): el borrado solo sale tras `Confirm`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum VoiceOps {
    #[default]
    Idle,
    Confirming(String),
    Working,
}

/// Lo que ocurre en la pestaña Voz (MB-09).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VoiceEvent {
    ClickDelete(String),
    Confirm,
    Cancel,
    Done,
}

/// La respuesta del `AdwAlertDialog` de borrar como evento: solo «delete» confirma; «cancel», la
/// vacía o cualquier otra cancelan.
pub fn response_event(response: &str) -> VoiceEvent {
    if response == "delete" {
        VoiceEvent::Confirm
    } else {
        VoiceEvent::Cancel
    }
}

/// Lo que debe hacer la ventana tras un [`VoiceEvent`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VoiceEffect {
    AskConfirm(String),
    SendDelete(String),
}

impl VoiceOps {
    /// Avanza la máquina y da el efecto, si lo hay. `SendDelete` solo sale de `Confirming`, con
    /// la clave capturada al hacer clic; lo que no toca en cada estado no hace nada.
    pub fn step(&mut self, event: VoiceEvent) -> Option<VoiceEffect> {
        match (std::mem::take(self), event) {
            (Self::Idle, VoiceEvent::ClickDelete(key)) => {
                *self = Self::Confirming(key.clone());
                Some(VoiceEffect::AskConfirm(key))
            }
            (Self::Confirming(key), VoiceEvent::Confirm) => {
                *self = Self::Working;
                Some(VoiceEffect::SendDelete(key))
            }
            (Self::Confirming(_), VoiceEvent::Cancel) | (Self::Working, VoiceEvent::Done) => None,
            (state, _) => {
                *self = state;
                None
            }
        }
    }
}
