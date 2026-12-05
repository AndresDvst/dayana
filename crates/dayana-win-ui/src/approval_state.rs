//! W-10a, tanda C1 (#43, RF-05.11): la parte pura de las aprobaciones de la isla y de la ventana,
//! sin nada de Windows ni de Slint, para poder probarla en Linux.
//!
//! La `Session` de la ventana de Windows (`ui.rs`) delega aquí su estado: cuál es la aprobación que
//! se ve y cuáles son los `approve` pedidos y sin contestar. La conducta es la misma de antes:
//! la misma tarjeta repetida no reinicia nada, un `Reply` con error de un `approve` la vuelve a
//! mostrar (con retardo nuevo) si sigue siendo la actual, y sin aprobación se oculta.

use std::collections::HashMap;

use dayana_common::dbus_api::ApprovalWire;

/// Lo que hay que hacer con la ventana (o la isla) al llegar un evento de aprobación. La parte pura
/// no toca la interfaz: solo dice qué tarjeta mostrar, cuál volver a mostrar con un error, o nada.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApprovalAction {
    /// Mostrar esta aprobación nueva (no se veía o es distinta de la que se veía).
    Show(ApprovalWire),
    /// Ocultar lo que hubiera (no hay aprobación, o la que llegó no se puede responder aquí).
    Hide,
    /// Nada: la misma tarjeta otra vez (el servidor repitió lo que ya se ve).
    Ignore,
    /// Volver a mostrar esta tarjeta porque el servidor rechazó su `approve`, con el error a la vista.
    ShowAgain(ApprovalWire, String),
    /// Mostrar el error del servidor tal cual, como error suelto: un `Reply` con error que no era de
    /// un `approve` nuestro (p. ej. un `send_text` rechazado), o cuya tarjeta ya no es la actual.
    Error(String),
}

/// El estado puro de las aprobaciones: la que está en pantalla y los `approve` en vuelo.
#[derive(Debug, Default)]
pub struct ApprovalState {
    /// La aprobación que está en pantalla, para volver a mostrarla si el servidor rechaza un `approve`.
    current: Option<ApprovalWire>,
    /// Los `approve` pedidos y sin contestar: el `id` de la llamada y la aprobación que se aprobó.
    approving: HashMap<u64, ApprovalWire>,
}

impl ApprovalState {
    pub fn new() -> Self {
        Self::default()
    }

    /// La aprobación que se ve ahora (si la hay).
    pub fn current(&self) -> Option<&ApprovalWire> {
        self.current.as_ref()
    }

    /// Llega un `Event::Approval`. La misma tarjeta otra vez no reinicia el retardo; una nueva
    /// sustituye a la anterior. Se decide si la tarjeta se puede mostrar aquí.
    ///
    /// `showable` dice si la interfaz puede pintar la tarjeta (la ventana solo pinta las `Normal`
    /// con vista). Si no se puede, se oculta y se olvida (falla cerrado).
    pub fn on_approval(
        &mut self,
        wire: Option<ApprovalWire>,
        showable: impl FnOnce(&ApprovalWire) -> bool,
    ) -> ApprovalAction {
        let Some(wire) = wire else {
            self.current = None;
            return ApprovalAction::Hide;
        };
        // La misma tarjeta otra vez (el servidor repite lo que ya se ve) no reinicia el retardo.
        if self.current.as_ref() == Some(&wire) {
            return ApprovalAction::Ignore;
        }
        if showable(&wire) {
            self.current = Some(wire.clone());
            ApprovalAction::Show(wire)
        } else {
            // Sin vista (no es una aprobación normal, D10): no se pinta nada ni se puede aprobar.
            self.current = None;
            ApprovalAction::Hide
        }
    }

    /// Llega un `Event::Reply`. Apunta el `approve` que se pidió (para poder volver a mostrar su
    /// tarjeta si el servidor lo rechaza). `None` no es una respuesta a un `approve` nuestro.
    pub fn on_reply(&mut self, id: u64, ok: bool, error: Option<String>) -> ApprovalAction {
        let again = self.approving.remove(&id);
        if ok {
            return ApprovalAction::Ignore;
        }
        let error = error.unwrap_or_else(|| "Dayana no aceptó la petición.".to_owned());
        // Un `approve` rechazado deja la aprobación pendiente: la tarjeta vuelve con el error. Pero si
        // entretanto llegó otra o ninguna, volver a mostrarla resucitaría una resuelta o taparía la nueva.
        match again.filter(|wire| self.current.as_ref() == Some(wire)) {
            Some(wire) => ApprovalAction::ShowAgain(wire, error),
            None => ApprovalAction::Error(error),
        }
    }

    /// Cuando se envía un `approve`: guarda la tarjeta aprobada por el `id` de la llamada, para
    /// reconocer su `Reply`. Sin aprobación viva para ese `id` no se guarda nada.
    pub fn note_approve_sent(&mut self, call: u64, id: u64) {
        if let Some(wire) = self.current.clone().filter(|w| w.id == id) {
            self.approving.insert(call, wire);
        }
    }

    /// Oculta la aprobación actual (la ventana se cierra o el enlace falla).
    pub fn clear(&mut self) {
        self.current = None;
    }
}

/// Lo que decide la isla que enseña ante una aprobación (RF-05.4, RF-05.11): sin botones cuando no
/// se puede contestar desde la isla. El texto y el *digest* salen del MISMO `approval_card` que usa
/// la ventana, para que lo aprobado sea lo mismo que se vio.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IslandApproval {
    /// Una aprobación normal con detalle no vacío y de 16 KiB como mucho: se puede contestar aquí.
    Buttons(IslandApprovalCard),
    /// Sin botones: una `normal` sin detalle o con un detalle mayor de 16 KiB, o un tipo desconocido.
    SeeInWindow(IslandApprovalCard),
    /// Sin botones: un `sudo` solo se contesta en su ventana de administrador.
    SudoNotice(IslandApprovalCard),
}

/// La tarjeta tal como se enseña en la isla: el título y el texto del MISMO `approval_card` de la
/// ventana, más el *digest* de lo mostrado. `approve_id` solo existe cuando se puede aprobar aquí.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IslandApprovalCard {
    pub title: String,
    pub text: String,
    pub digest: [u8; 32],
    pub approve_id: Option<u64>,
    /// El id que responde «Cancelar»: solo si la ventana también deja rechazar este caso.
    pub reject_id: Option<u64>,
    /// Si se ofrece «Ver en la ventana»: solo cuando allí sí se puede ver y contestar.
    pub open_window: bool,
}

/// El detalle de una `normal` cabe en la isla si no está vacío y no pasa de 16 KiB.
pub const ISLAND_DETAIL_MAX: usize = 16 * 1024;

/// Qué enseña la isla ante una aprobación. El texto y el *digest* salen del MISMO `approval_card` que
/// usa la ventana. Sudo y los tipos desconocidos no se aprueban desde la isla: sin botones. Una `normal`
/// que no cabe se ve (y se puede cancelar) aquí, pero solo se aprueba en la ventana.
pub fn island_approval(wire: &ApprovalWire) -> Option<IslandApproval> {
    let card = dayana_common::ui_text::approval_card(wire)?;
    let digest = dayana_common::ui_text::shown_digest(&card);
    let loaded = IslandApprovalCard {
        approve_id: card.approve_id,
        // Solo las `normal` traen id; la ventana las pinta todas y deja cancelarlas.
        reject_id: card.approve_id,
        open_window: false,
        title: card.title,
        text: card.text,
        digest,
    };
    match card.kind {
        dayana_common::ui_text::CardKind::Sudo => Some(IslandApproval::SudoNotice(loaded)),
        dayana_common::ui_text::CardKind::Unknown => Some(IslandApproval::SeeInWindow(loaded)),
        dayana_common::ui_text::CardKind::Normal => {
            if !wire.detail.is_empty() && wire.detail.len() <= ISLAND_DETAIL_MAX {
                Some(IslandApproval::Buttons(loaded))
            } else {
                // Sin botones en la isla: no se contesta aquí, así que no lleva id.
                Some(IslandApproval::SeeInWindow(IslandApprovalCard {
                    approve_id: None,
                    open_window: true,
                    ..loaded
                }))
            }
        }
    }
}
