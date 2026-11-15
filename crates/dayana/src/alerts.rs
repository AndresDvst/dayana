//! Avisos de la isla (F5-U01, RF-08.11, ADR-32): los últimos 5, solo en memoria. La propiedad
//! D-Bus `Alerts` los publica y `DismissAlert` los quita.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use dayana_common::config::ProviderKind;
use dayana_common::{cut_chars, is_unsafe_char};
use tokio::sync::watch;

use crate::providers::{SlotState, SlotStatus};

/// Cuántos avisos se guardan: el sexto echa al más viejo.
const CAP: usize = 5;
/// Tope del texto entero de un aviso, en caracteres: cabe una ruta larga y la acción que la sigue
/// (p. ej. «chmod 600»). Desvío del 200 del plan, por M2 de la G2.
const TEXT_MAX: usize = 300;
/// Tope del trozo que viene de fuera (título, workflow, repo), en caracteres.
const EXTERNAL_MAX: usize = 80;

/// Nivel de un aviso. Por D-Bus viaja como texto (`as_str`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    /// Para saber: no pide nada al usuario.
    Info,
    /// Algo no funciona y el usuario puede arreglarlo (una clave, la configuración, la voz).
    Warn,
}

impl Level {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Level::Info => "info",
            Level::Warn => "warn",
        }
    }
}

/// `(id, nivel, texto)`.
pub type Alert = (u64, Level, String);

/// Los avisos vivos, del más viejo al más nuevo. El FIFO es el valor del `watch`: su candado de
/// escritura serializa `push` y `dismiss`, así que los ids entran en la lista en orden y cada cambio
/// llega a quien escucha.
pub struct AlertStore {
    rows: watch::Sender<Vec<Alert>>,
    /// El próximo id; empieza en 1 (la isla rechaza el 0) y nunca se reutiliza.
    next: AtomicU64,
}

impl AlertStore {
    #[must_use]
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            rows: watch::Sender::new(Vec::new()),
            next: AtomicU64::new(1),
        })
    }

    /// Añade un aviso: sin control, bidi ni ancho cero (los saltos de línea pasan a espacio) y de 300
    /// caracteres como mucho. Si ya hay uno con el mismo nivel y texto, no añade otro: un aviso que
    /// se repite no echa a los demás.
    pub fn push(&self, level: Level, text: &str) {
        let clean = text
            .chars()
            .map(|c| if matches!(c, '\n' | '\r') { ' ' } else { c })
            .filter(|c| !is_unsafe_char(*c));
        let text = cut_chars(clean, TEXT_MAX);
        self.rows.send_if_modified(|rows| {
            if rows.iter().any(|(_, l, t)| *l == level && *t == text) {
                return false;
            }
            // Dentro del candado: el id y la posición en la lista van a la par.
            let id = self.next.fetch_add(1, Ordering::Relaxed);
            if rows.len() >= CAP {
                rows.remove(0);
            }
            rows.push((id, level, text));
            true
        });
    }

    /// Quita el aviso `id`. `false` si no existía (y entonces no publica nada).
    pub fn dismiss(&self, id: u64) -> bool {
        self.rows.send_if_modified(|rows| {
            let before = rows.len();
            rows.retain(|(row, _, _)| *row != id);
            rows.len() != before
        })
    }

    /// Los avisos de ahora, sin crear un receptor.
    #[must_use]
    pub fn snapshot(&self) -> Vec<Alert> {
        self.rows.borrow().clone()
    }

    #[must_use]
    pub fn watch(&self) -> watch::Receiver<Vec<Alert>> {
        self.rows.subscribe()
    }
}

/// El trozo de un aviso que viene de fuera: sin control, bidi, saltos ni ancho cero, y de 80
/// caracteres como mucho.
#[must_use]
pub fn clip(external: &str) -> String {
    cut_chars(
        external.chars().filter(|c| !is_unsafe_char(*c)),
        EXTERNAL_MAX,
    )
}

/// Un aviso por cada proveedor que acaba de quedar desactivado por la clave o el saldo. Compara por
/// `kind`, porque la clave es de cada proveedor: uno que ya estaba así no vuelve a avisar, y uno que
/// no estaba en `before` no tiene con qué compararse.
#[must_use]
pub fn provider_alerts(before: &[SlotStatus], after: &[SlotStatus]) -> Vec<String> {
    let user_fix = |s: &SlotStatus| matches!(s.state, SlotState::Disabled { reason, .. } if reason.needs_user_fix());
    let mut kinds: Vec<ProviderKind> = Vec::new();
    for kind in after.iter().filter(|s| user_fix(s)).map(|s| s.kind) {
        let known = before.iter().any(|s| s.kind == kind);
        let already = before.iter().any(|s| s.kind == kind && user_fix(s));
        if known && !already && !kinds.contains(&kind) {
            kinds.push(kind);
        }
    }
    kinds
        .into_iter()
        .map(|kind| format!("La clave de {} no vale: corrígela en Ajustes", kind.name()))
        .collect()
}
