//! Color de acento de la isla y de la ventana (RF-06.9, RF-06.4, ADR-74). La isla tiene su copia de
//! `accent_for` en `model.js` (`accentFor`), comprobada con `extension/…/tests/accent_cases.tsv`.

/// Color sRGB de 8 bits por canal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rgb {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl Rgb {
    /// Solo `#RRGGBB` exacto (mayúsculas o minúsculas); cualquier otra cosa es `None`.
    #[must_use]
    pub fn parse_hex(text: &str) -> Option<Rgb> {
        let digits = text.strip_prefix('#')?;
        // `is_ascii_hexdigit` evita que `from_str_radix` acepte un `+` inicial.
        if digits.len() != 6 || !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        // CC-03, `.ok()` justificado: los dígitos ya son hexadecimales ASCII, no puede fallar.
        let channel = |i: usize| u8::from_str_radix(&digits[i..i + 2], 16).ok();
        Some(Rgb {
            r: channel(0)?,
            g: channel(2)?,
            b: channel(4)?,
        })
    }

    /// `#RRGGBB` en mayúsculas.
    #[must_use]
    pub fn to_hex(self) -> String {
        format!("#{:02X}{:02X}{:02X}", self.r, self.g, self.b)
    }

    /// Luminancia relativa de WCAG 2.
    fn luminance(self) -> f64 {
        let linear = |c: u8| {
            let c = f64::from(c) / 255.0;
            if c <= 0.04045 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * linear(self.r) + 0.7152 * linear(self.g) + 0.0722 * linear(self.b)
    }
}

/// Contraste de WCAG 2 entre dos colores, de 1 a 21; simétrico.
#[must_use]
pub fn contrast(a: Rgb, b: Rgb) -> f64 {
    let (la, lb) = (a.luminance(), b.luminance());
    (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
}

/// Contraste mínimo del texto normal (RF-06.4).
const MIN_CONTRAST: f64 = 4.5;

/// El acento que se usa de verdad sobre `bg`: el pedido si llega a 4,5:1 y, si no, el primer paso del
/// 5 % hacia el blanco o el negro (el que más contrasta con el fondo) que llega.
#[must_use]
pub fn accent_for(bg: Rgb, accent: Rgb) -> Rgb {
    if contrast(accent, bg) >= MIN_CONTRAST {
        return accent;
    }
    let white = Rgb {
        r: 255,
        g: 255,
        b: 255,
    };
    let black = Rgb { r: 0, g: 0, b: 0 };
    let target = if contrast(white, bg) >= contrast(black, bg) {
        255u32
    } else {
        0
    };
    let mix = |c: u8, k: u32| {
        // Entero y con redondeo, como la copia de la isla. CC-03: el resultado es una media de
        // valores de 0 a 255, así que el `unwrap_or` no se alcanza.
        u8::try_from((u32::from(c) * (20 - k) + target * k + 10) / 20).unwrap_or(u8::MAX)
    };
    let mut best = accent;
    for k in 1..=20 {
        best = Rgb {
            r: mix(accent.r, k),
            g: mix(accent.g, k),
            b: mix(accent.b, k),
        };
        if contrast(best, bg) >= MIN_CONTRAST {
            break;
        }
    }
    best
}

/// El violeta de Dayana: el acento fuera de Windows y el que se usa si el sistema no da ninguno.
pub const VIOLET: Rgb = Rgb {
    r: 0xA7,
    g: 0x8B,
    b: 0xFA,
};

/// `[ui] accent`: el color del sistema (solo Windows lo sigue de verdad) o uno fijo.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Accent {
    System,
    Color(Rgb),
}

impl Accent {
    /// Estricto: `system` o `#RRGGBB`; `None` con cualquier otra cosa.
    #[must_use]
    pub fn parse(text: &str) -> Option<Accent> {
        if text == "system" {
            return Some(Accent::System);
        }
        Rgb::parse_hex(text).map(Accent::Color)
    }

    /// El de la plataforma: el del sistema en Windows y el violeta de Dayana fuera de él (ADR-74).
    /// Es el que vale cuando `[ui] accent` falta o no se reconoce. `windows` se pasa para poder
    /// probar las dos ramas en cualquier SO.
    #[must_use]
    pub fn platform_default(windows: bool) -> Accent {
        if windows {
            Accent::System
        } else {
            Accent::Color(VIOLET)
        }
    }

    /// El color que se pinta: el fijo, o el del sistema (`system`) y, sin él, el violeta de Dayana.
    #[must_use]
    pub fn resolve(self, system: Option<Rgb>) -> Rgb {
        match self {
            Accent::Color(rgb) => rgb,
            Accent::System => system.unwrap_or(VIOLET),
        }
    }

    /// `system` o `#RRGGBB`, como va en `config.toml` y por D-Bus.
    #[must_use]
    pub fn as_config_str(self) -> String {
        match self {
            Accent::System => "system".to_owned(),
            Accent::Color(rgb) => rgb.to_hex(),
        }
    }
}

impl Default for Accent {
    /// Sin `[ui] accent`, el de la plataforma: [`Accent::platform_default`].
    fn default() -> Self {
        Accent::platform_default(cfg!(windows))
    }
}
