//! Lo de `search` que no depende del sistema: los topes, el recuento y el texto. Lo comparten
//! `linux/read.rs` y `windows.rs` (#131); cada uno recorre las carpetas a su manera.

use super::text::{MAX_VISITED, clean};
use crate::exec::ToolOutput;
use crate::tools::{CANCELLED, done};
use dayana_common::db::Outcome;

/// Resultados de `search`.
const SEARCH_HITS: usize = 50;
/// Niveles que baja `search`; los hijos directos de la raíz son el nivel 1.
const SEARCH_DEPTH: usize = 5;

/// Por qué un recorrido de `search` acabó antes de tiempo.
pub(super) enum Stop {
    Hits,
    Visited,
    Cancelled,
}

/// Lo que lleva visto y encontrado un recorrido.
pub(super) struct Search {
    query: String,
    hits: Vec<String>,
    visited: usize,
    /// Quedó alguna carpeta sin recorrer por el tope de niveles.
    deep: bool,
    /// Carpetas que no se pudieron abrir o leer enteras.
    pub(super) unreadable: usize,
    /// Entradas que no se pudieron comprobar: en Windows, enlaces que casan (no se siguen) y nombres
    /// que no se pueden clasificar.
    pub(super) unchecked: usize,
}

impl Search {
    pub(super) fn new(query: &str) -> Self {
        Search {
            query: query.to_lowercase(),
            hits: Vec::new(),
            visited: 0,
            deep: false,
            unreadable: 0,
            unchecked: 0,
        }
    }

    /// Cuenta una entrada más; `Err` si ya se miraron [`MAX_VISITED`].
    pub(super) fn visit(&mut self) -> Result<(), Stop> {
        if self.visited == MAX_VISITED {
            return Err(Stop::Visited);
        }
        self.visited += 1;
        Ok(())
    }

    /// `name` contiene lo buscado, sin distinguir mayúsculas.
    pub(super) fn matches(&self, name: &str) -> bool {
        name.to_lowercase().contains(&self.query)
    }

    /// Si hay que recorrer una entrada del nivel `depth`; apunta si es el tope lo que lo impide.
    pub(super) fn enter(&mut self, is_dir: bool, depth: usize) -> bool {
        self.deep |= is_dir && depth == SEARCH_DEPTH;
        is_dir && depth < SEARCH_DEPTH
    }

    /// Apunta un resultado; `Err` si ya hay [`SEARCH_HITS`].
    pub(super) fn hit(&mut self, path: &str) -> Result<(), Stop> {
        if self.hits.len() == SEARCH_HITS {
            return Err(Stop::Hits);
        }
        self.hits.push(clean(path));
        Ok(())
    }

    /// Lo que recibe el modelo tras un recorrido que acabó en `end`: los resultados y, si faltó algo,
    /// por qué. El aviso de tope va siempre el último.
    pub(super) fn finish(self, end: Result<(), Stop>) -> Result<String, ToolOutput> {
        let notice = match end {
            Ok(()) if self.deep => Some(format!("(no se bajó de {SEARCH_DEPTH} niveles)")),
            Ok(()) => None,
            Err(Stop::Hits) => Some(format!(
                "(hay más de {SEARCH_HITS} resultados; afina la búsqueda)"
            )),
            Err(Stop::Visited) => Some(format!(
                "(se paró tras mirar {MAX_VISITED} entradas; busca en una carpeta más concreta)"
            )),
            Err(Stop::Cancelled) => return Err(done(Outcome::Cancelled, CANCELLED)),
        };
        let mut lines = self.hits;
        if lines.is_empty() {
            lines.push("no hay resultados".to_owned());
        }
        let unreadable = match self.unreadable {
            0 => None,
            1 => Some("1 carpeta no se pudo leer".to_owned()),
            n => Some(format!("{n} carpetas no se pudieron leer")),
        };
        let unchecked = match self.unchecked {
            0 => None,
            1 => Some("1 entrada no se comprobó (enlace o nombre no admitido)".to_owned()),
            n => Some(format!(
                "{n} entradas no se comprobaron (enlaces o nombres no admitidos)"
            )),
        };
        lines.extend(
            [unreadable, unchecked]
                .into_iter()
                .flatten()
                .map(|t| format!("{t}; el resultado puede estar incompleto")),
        );
        lines.extend(notice);
        Ok(lines.join("\n"))
    }
}
