//! La emoción de la isla al acabar un turno (MB-16, RF-06.8, D-38).

use dayana_common::db::{Approval, Outcome};
use dayana_common::dbus_api::{MOOD_CELEBRATE, MOOD_HAPPY};

/// La emoción de las acciones de un turno (`outcome` y `approval` de cada fila de `actions`):
/// todas `ok` y ninguna aprobación mala → `happy`, o `celebrate` si alguna crítica se aprobó.
/// Sin acciones, o con cualquier fallo, rechazo o caducidad, ninguna.
pub(super) fn mood_for(actions: &[(Outcome, Approval)]) -> Option<&'static str> {
    let mut celebrate = false;
    for &(outcome, approval) in actions {
        match approval {
            Approval::NotRequired => {}
            Approval::Approved(_) => celebrate = true,
            // La aprobación mala manda, aunque el `outcome` dijera `ok`.
            Approval::Rejected | Approval::Expired | Approval::Cancelled => return None,
        }
        if outcome != Outcome::Ok {
            return None;
        }
    }
    match (actions.is_empty(), celebrate) {
        (true, _) => None,
        (false, true) => Some(MOOD_CELEBRATE),
        (false, false) => Some(MOOD_HAPPY),
    }
}
