//! Lo que Dayana lee de `/proc` y comparten `policy::caller` (quién llama por D-Bus) y
//! `tools::process` (qué procesos se pueden cerrar).
//!
//! El analizador de `stat` del *reaper* es aparte a propósito: solo necesita estado y PPid y lee un
//! archivo más barato que `status`.

use std::fs;
use std::io;
use std::path::Path;

/// Raíz de `/proc` en producción; las pruebas pasan una carpeta falsa.
pub const PROC_ROOT: &str = "/proc";

/// Tope de antecesores: una cadena más larga es anómala. Nunca se trunca en silencio donde importa
/// (la política falla cerrada), porque truncar podría esconder al demonio.
pub const MAX_ANCESTORS: usize = 64;

fn invalid(msg: String) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg)
}

/// `PPid` de `<root>/<pid>/status`; ausente o mal formado es error.
pub(crate) fn read_ppid(root: &Path, pid: u32) -> io::Result<u32> {
    let path = root.join(pid.to_string()).join("status");
    let status = fs::read_to_string(&path)?;
    match status
        .lines()
        .find_map(|line| line.strip_prefix("PPid:"))
        .map(|value| value.trim().parse::<u32>())
    {
        Some(Ok(ppid)) => Ok(ppid),
        _ => Err(invalid(format!("PPid ilegible en {}", path.display()))),
    }
}

/// Resultado de [`ancestors`]: la cadena leída hasta donde se pudo y, si se cortó antes de llegar
/// al PID 1, por qué.
pub(crate) struct Chain {
    /// Antecesores de `from` hacia arriba, sin incluirlo; acaba en 1 si `broken` es `None`.
    pub ids: Vec<u32>,
    pub broken: Option<io::Error>,
}

impl Chain {
    /// Modo estricto: la cadena entera o error (quien decide una política falla cerrado).
    pub(crate) fn strict(self) -> io::Result<Vec<u32>> {
        match self.broken {
            None => Ok(self.ids),
            Some(e) => Err(e),
        }
    }
}

/// Antecesores de `from` hasta el PID 1, que es el único final válido. Se corta si un `PPid` no se
/// puede leer, si es 0 (el padre está fuera de este espacio de PID), si se repite (un ciclo, que
/// solo da un `/proc` falso) o si pasa de [`MAX_ANCESTORS`]. `broken` dice cuál fue; quien tolera
/// una cadena parcial usa `ids` tal cual y quien no, [`Chain::strict`].
pub(crate) fn ancestors(root: &Path, from: u32) -> Chain {
    let mut ids = Vec::new();
    let mut current = from;
    while current != 1 {
        let parent = match read_ppid(root, current) {
            Ok(parent) => parent,
            Err(e) => {
                return Chain {
                    ids,
                    broken: Some(e),
                };
            }
        };
        if parent == 0 || parent == from || ids.contains(&parent) || ids.len() == MAX_ANCESTORS {
            return Chain {
                ids,
                broken: Some(invalid(format!(
                    "cadena de PPid rota, con ciclo o demasiado larga desde el PID {from}"
                ))),
            };
        }
        ids.push(parent);
        current = parent;
    }
    Chain { ids, broken: None }
}
