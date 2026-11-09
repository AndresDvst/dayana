//! Identificador de aprobación y decisión del usuario (ADR-12, ADR-16).

use std::num::NonZeroU64;

/// Contador en memoria desde 1; en D-Bus, 0 significa «ninguna». Por eso nunca es 0.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ApprovalId(NonZeroU64);

impl ApprovalId {
    /// `None` si `n` es 0.
    pub fn new(n: u64) -> Option<Self> {
        NonZeroU64::new(n).map(Self)
    }

    pub fn get(self) -> u64 {
        self.0.get()
    }
}

/// Quién contestó la aprobación.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApprovedBy {
    Voice,
    Island,
    Window,
    SudoWindow,
}

/// Respuesta a una petición de aprobación.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    Approved { id: ApprovalId, by: ApprovedBy },
    Rejected,
    Expired,
    Cancelled,
}
