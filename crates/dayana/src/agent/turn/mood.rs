//! La emoción de la isla al acabar un turno (MB-16, RF-06.8, D-38).

use dayana_common::db::{Approval, Outcome};
use dayana_common::dbus_api::WireMood;

/// La emoción de las llamadas de un turno (`outcome` y `approval` de cada una, con fila en `actions`
/// o sin ella): todas `ok` y ninguna aprobación mala → `Happy`, o `Celebrate` si alguna crítica se
/// aprobó. Sin llamadas, o con cualquier fallo, rechazo o caducidad, ninguna.
// shortcut: una orden de energía (apagar, reiniciar, cerrar sesión) deja antes su fila «pedida» como `NotExecuted` (M3), así que nunca da emoción aunque salga bien; mirar el motivo `en_curso` si se quiere celebrar (con el equipo apagándose, nadie la vería).
pub(super) fn mood_for(actions: &[(Outcome, Approval)]) -> Option<WireMood> {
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
        (false, true) => Some(WireMood::Celebrate),
        (false, false) => Some(WireMood::Happy),
    }
}
