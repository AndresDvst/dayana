//! W-08a, parte 3 (#38, RF-05, ADR-66): la orden de un solo uso que el demonio manda a
//! `dayana-win-ui --shell-op` por una tubería heredada. Un JSON por línea, con tope.
//!
//! Todo lo que llega por la tubería es hostil: la línea se lee con tope, los campos desconocidos son
//! un error y ningún error repite lo recibido. Es código puro: corre igual en Linux y en Windows.

use std::fmt;

use serde::{Deserialize, Serialize};

/// Tope de la línea de una orden: 256 KiB. Una orden lleva una ruta o un destino, no un archivo.
pub const MAX_SHELL_OP_BYTES: usize = 256 * 1024;

/// La orden terminó bien.
pub const EXIT_OK: u8 = 0;
/// La orden era válida pero la operación falló (papelera, open o fondo).
pub const EXIT_FAILED: u8 = 1;
/// La petición no se entendió o no se pudo leer.
pub const EXIT_BAD_REQUEST: u8 = 2;

/// Una orden de un solo uso del demonio: mandar una ruta a la papelera, abrir un destino o poner un
/// fondo de pantalla.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", deny_unknown_fields, rename_all = "snake_case")]
pub enum ShellOp {
    Trash {
        path: String,
    },
    Open {
        target: String,
    },
    /// Poner `path` de fondo de pantalla (W-10c).
    Wallpaper {
        path: String,
    },
}

/// Un error de la orden de la tubería. No lleva nada de la línea: serde_json repite valores.
#[derive(Debug, thiserror::Error)]
pub enum ShellOpError {
    #[error("orden no válida")]
    Invalid,
    #[error("no se pudo codificar la orden")]
    Encode,
}

impl ShellOp {
    /// La línea de la orden: el JSON y un único `\n` al final (serde_json escapa los saltos de dentro).
    pub fn to_line(&self) -> Result<String, ShellOpError> {
        let mut line = serde_json::to_string(self).map_err(|_| ShellOpError::Encode)?;
        line.push('\n');
        Ok(line)
    }

    /// Lee la línea de una orden. Tiene que ser una sola línea JSON terminada en `\n`, de a lo sumo
    /// [`MAX_SHELL_OP_BYTES`] bytes, sin NUL y sin nada después del salto. Cualquier otra cosa es
    /// [`ShellOpError::Invalid`], para no adivinar una orden.
    pub fn from_line(line: &[u8]) -> Result<Self, ShellOpError> {
        if line.len() > MAX_SHELL_OP_BYTES {
            return Err(ShellOpError::Invalid);
        }
        if line.contains(&0) {
            return Err(ShellOpError::Invalid);
        }
        // Una sola línea: el JSON ocupa todo menos el `\n` final, y no hay más saltos.
        let body = line.strip_suffix(b"\n").ok_or(ShellOpError::Invalid)?;
        if body.is_empty() || body.contains(&b'\n') {
            return Err(ShellOpError::Invalid);
        }
        serde_json::from_slice(body).map_err(|_| ShellOpError::Invalid)
    }
}

// A mano: una orden lleva una ruta o un destino que no debe salir en un registro.
impl fmt::Display for ShellOp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Trash { .. } => f.write_str("Trash(..)"),
            Self::Open { .. } => f.write_str("Open(..)"),
            Self::Wallpaper { .. } => f.write_str("Wallpaper(..)"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_keeps_the_order() {
        for op in [
            ShellOp::Trash {
                path: r"C:\Users\u\a.txt".to_owned(),
            },
            ShellOp::Open {
                target: "https://example.com".to_owned(),
            },
            ShellOp::Wallpaper {
                path: r"C:\Users\u\foto.png".to_owned(),
            },
        ] {
            let line = op.to_line().expect("codificar");
            assert!(line.ends_with('\n'));
            assert_eq!(ShellOp::from_line(line.as_bytes()).expect("leer"), op);
        }
    }

    #[test]
    fn a_well_formed_line_is_read() {
        let op =
            ShellOp::from_line(b"{\"op\":\"trash\",\"path\":\"C:\\\\x\"}\n").expect("orden válida");
        assert_eq!(
            op,
            ShellOp::Trash {
                path: r"C:\x".to_owned()
            }
        );
    }

    #[test]
    fn rejects_an_extra_field_or_an_unknown_op() {
        assert!(ShellOp::from_line(b"{\"op\":\"trash\",\"path\":\"x\",\"extra\":1}\n").is_err());
        assert!(ShellOp::from_line(b"{\"op\":\"borrar\",\"path\":\"x\"}\n").is_err());
        assert!(
            ShellOp::from_line(b"{\"op\":\"wallpaper\",\"path\":\"x\",\"extra\":1}\n").is_err()
        );
        assert!(ShellOp::from_line(b"{\"op\":\"wallpaper\",\"target\":\"x\"}\n").is_err());
    }

    #[test]
    fn rejects_empty_nul_two_lines_and_no_newline() {
        assert!(ShellOp::from_line(b"").is_err());
        assert!(ShellOp::from_line(b"\n").is_err());
        assert!(ShellOp::from_line(b"{\"op\":\"trash\",\"path\":\"a\0b\"}\n").is_err());
        assert!(ShellOp::from_line(b"{\"op\":\"trash\",\"path\":\"x\"}\n\n").is_err());
        assert!(ShellOp::from_line(b"{\"op\":\"trash\",\"path\":\"x\"}").is_err());
    }

    #[test]
    fn rejects_over_the_limit() {
        let mut line = vec![b'a'; MAX_SHELL_OP_BYTES];
        line.push(b'\n');
        assert!(ShellOp::from_line(&line).is_err());
    }
}
