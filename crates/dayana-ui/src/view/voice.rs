//! Lo de la pestaña Voz de Ajustes (MB-06, MB-09, ADR-42, RF-06.7) que depende de D-Bus: la muestra
//! y el catálogo de voces, sin GTK. El resto está en `dayana_common::ui_settings` (W-11b).

use dayana_common::config::is_voice_name;

// Movidos a `dayana-common` (W-11b): los comparte la ventana de Windows.
pub use dayana_common::ui_settings::{
    LENGTH_SPIN, NOISE_SPIN, NOISE_W_SPIN, SENSITIVITY_SPIN, SPEECH_DEFAULT, SPIN_DIGITS, Spin,
    UNTOUCHED_TOLERANCE, VoiceFieldError, VoiceScan, WAKE_THRESHOLD_DEFAULT, apply_voice_tab,
    clamp_threshold, installed_voices, scan_voices, sensitivity_note, sensitivity_shown,
    speech_to_save, threshold_to_save,
};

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
