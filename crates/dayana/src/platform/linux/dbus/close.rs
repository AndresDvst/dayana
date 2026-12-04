//! `close_app` (F4-U04, RF-07.9, ADR-14): el demonio no cierra nada. Emite `CloseAppRequested(req,
//! consulta)` y la isla elige entre las apps en marcha y pide `request_quit()`, que deja guardar.
//! La isla contesta con `CloseAppDone(req, outcome, nombres)`, que llega a [`CloseSlot::answer`].

use std::sync::{Arc, Mutex};
use std::time::Duration;

use dayana_common::db::Outcome;
use dayana_common::dbus_api::OBJECT_PATH;
use dayana_common::is_unsafe_char;
use tokio::sync::oneshot;
use zbus::object_server::SignalEmitter;

use super::Service;
use crate::daemon::lock_recovering;
use crate::exec::ToolOutput;

/// Sin isla: no se pudo emitir la petición, o no hay hueco al que contestar (arquitectura F4.3).
pub const CLOSE_NO_ISLAND: &str = "No puedo cerrar apps sin la isla de Dayana";
/// Plazo vencido (M7 de la G2). En el bus real también es lo que pasa sin isla: la señal se emite
/// igual y nadie contesta. El texto vale para los dos casos.
pub(super) const CLOSE_LATE: &str = "La isla de Dayana no contestó a tiempo (puede que no esté activa); si lo estaba, puede que la app se haya cerrado igualmente.";
/// Lo que se espera a la isla.
const CLOSE_TIMEOUT: Duration = Duration::from_secs(3);
/// Caracteres de cada nombre que vuelve al modelo (O-20): un nombre de app no necesita más.
pub(super) const NAME_MAX_CHARS: usize = 200;
/// Nombres que vuelven al modelo; la isla ya manda 10 como mucho.
const NAMES_MAX: usize = 10;

/// Lo que contestó la isla, ya traducido del `outcome` de D-Bus y con los nombres saneados.
#[derive(Debug, Clone, PartialEq, Eq)]
enum CloseReply {
    /// 0: se pidió `request_quit()` a esta app.
    Asked(String),
    /// 1: ninguna app abierta coincide.
    NotFound,
    /// 2: coinciden varias; no se cerró ninguna.
    Ambiguous(Vec<String>),
    /// 3: la app no aceptó cerrarse (`request_quit()` dio `false`).
    Refused(String),
    /// 4: la isla falló por dentro.
    IslandFailed,
    /// Un `outcome` que este demonio no conoce.
    Unknown(u32),
}

impl CloseReply {
    /// La frontera de D-Bus: `names` viene de la isla, pero son nombres de apps de terceros.
    fn from_wire(outcome: u32, names: &[String]) -> Self {
        let names: Vec<String> = names
            .iter()
            .take(NAMES_MAX)
            .map(|n| clean_name(n))
            .collect();
        // Sin nombre (o vacío tras sanear) el texto dice «la app»: no es un fallo que esconder.
        let first = names.first().cloned().unwrap_or_default();
        match outcome {
            0 => Self::Asked(first),
            1 => Self::NotFound,
            2 => Self::Ambiguous(names),
            3 => Self::Refused(first),
            4 => Self::IslandFailed,
            other => Self::Unknown(other),
        }
    }

    fn into_output(self) -> ToolOutput {
        match self {
            // shortcut: Outcome::Ok en actions = «se pidió cerrar», no «cerrada»; distinguirlo si el registro gana un estado «pedido».
            Self::Asked(name) => ToolOutput {
                content: format!(
                    "pedí que se cierre {}; si tiene algo sin guardar, preguntará",
                    quoted_or(&name, "la app")
                ),
                outcome: Outcome::Ok,
                exit_code: None,
            },
            Self::NotFound => error("no encontré esa app entre las abiertas; no se cerró nada"),
            Self::Ambiguous(names) if names.is_empty() => {
                error("no se cerró nada: la consulta coincide con varias apps abiertas; di cuál")
            }
            Self::Ambiguous(names) => {
                let list: Vec<String> = names.iter().map(|n| format!("«{n}»")).collect();
                error(&format!(
                    "no se cerró nada: la consulta coincide con varias apps abiertas ({}); di cuál",
                    list.join(", ")
                ))
            }
            Self::Refused(name) => error(&format!(
                "{} no aceptó cerrarse; no se cerró",
                quoted_or(&name, "la app")
            )),
            Self::IslandFailed => {
                error("la isla falló al intentar cerrar la app; no se sabe si se cerró")
            }
            Self::Unknown(n) => error(&format!(
                "la isla dio una respuesta que no entiendo ({n}); no se sabe si se cerró"
            )),
        }
    }
}

/// «X» entre comillas, o `otherwise` si el nombre quedó vacío tras sanearlo.
fn quoted_or(name: &str, otherwise: &str) -> String {
    if name.is_empty() {
        otherwise.to_owned()
    } else {
        format!("«{name}»")
    }
}

/// El contador y el hueco, bajo el mismo candado.
#[derive(Debug, Default)]
struct State {
    last_req: u64,
    pending: Option<(u64, oneshot::Sender<CloseReply>)>,
}

/// El único hueco de `close_app`: los turnos van de uno en uno, así que dos a la vez es un error.
#[derive(Debug, Default)]
pub struct CloseSlot {
    state: Mutex<State>,
}

impl CloseSlot {
    #[must_use]
    pub fn new() -> Arc<Self> {
        Arc::default()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        lock_recovering(&self.state, "del hueco de close_app")
    }

    /// Pide a la isla que cierre `query` y espera su respuesta [`CLOSE_TIMEOUT`]. El hueco se libera
    /// siempre: al contestar, al vencer el plazo o si se suelta el futuro (un turno cancelado).
    pub async fn ask(&self, conn: &zbus::Connection, query: &str) -> ToolOutput {
        let (tx, rx) = oneshot::channel();
        let req = {
            let mut state = self.lock();
            if state.pending.is_some() {
                return error("ya hay otra petición de cerrar una app en curso; inténtalo después");
            }
            // Nunca 0: el 0 no es un `req`, así que un `CloseAppDone(0, …)` no casa con nada.
            state.last_req = state.last_req.wrapping_add(1).max(1);
            state.pending = Some((state.last_req, tx));
            state.last_req
        };
        let _free = FreeOnDrop { slot: self, req };
        let emitted = match SignalEmitter::new(conn, OBJECT_PATH) {
            Ok(emitter) => Service::close_app_requested(&emitter, req, query).await,
            Err(e) => Err(e),
        };
        if let Err(e) = emitted {
            tracing::warn!(req, error = %e, "no se pudo pedir a la isla que cierre una app");
            return error(CLOSE_NO_ISLAND);
        }
        match tokio::time::timeout(CLOSE_TIMEOUT, rx).await {
            Ok(Ok(reply)) => reply.into_output(),
            // El emisor solo se suelta sin contestar si el hueco se vació por otro lado.
            Ok(Err(_)) => error(CLOSE_NO_ISLAND),
            Err(_) => {
                tracing::warn!(req, "la isla no contestó a close_app a tiempo");
                error(CLOSE_LATE)
            }
        }
    }

    /// La respuesta de la isla. `true` solo si `req` es el de la petición en curso y `ask` aún la
    /// esperaba: entonces la resuelve y vacía el hueco. Un `req` ajeno, ya usado o que llega tras el
    /// plazo da `false` y no cambia nada. Los nombres vuelven al modelo: se sanean y se recortan.
    pub fn answer(&self, req: u64, outcome: u32, names: &[String]) -> bool {
        let taken = self.lock().pending.take_if(|(pending, _)| *pending == req);
        let Some((_, tx)) = taken else {
            return false;
        };
        tx.send(CloseReply::from_wire(outcome, names)).is_ok()
    }
}

/// Vacía el hueco de `req` al soltarse, si sigue siendo suyo.
struct FreeOnDrop<'a> {
    slot: &'a CloseSlot,
    req: u64,
}

impl Drop for FreeOnDrop<'_> {
    fn drop(&mut self) {
        self.slot
            .lock()
            .pending
            .take_if(|(pending, _)| *pending == self.req);
    }
}

/// Espacios en blanco a un espacio, sin lo que no se ve ([`is_unsafe_char`]) y recortado.
fn clean_name(name: &str) -> String {
    name.chars()
        .map(|c| if c.is_whitespace() { ' ' } else { c })
        .filter(|c| !is_unsafe_char(*c))
        .take(NAME_MAX_CHARS)
        .collect::<String>()
        .trim()
        .to_owned()
}

fn error(content: &str) -> ToolOutput {
    ToolOutput {
        content: content.to_owned(),
        outcome: Outcome::Error,
        exit_code: None,
    }
}

#[cfg(test)]
mod tests {
    use super::CloseReply;

    /// La isla manda estos números (`model.js`); el demonio los lee aquí.
    const MODEL_JS: &str =
        include_str!("../../../../../../extension/dayana@andresdvst.github.io/model.js");

    /// `(nombre, valor)` de cada `export const CLOSE_<nombre> = <valor>;` de `model.js`.
    fn close_constants() -> Vec<(String, u32)> {
        MODEL_JS
            .lines()
            .filter_map(|line| line.trim().strip_prefix("export const CLOSE_"))
            .map(|rest| {
                let (name, value) = rest.split_once('=').expect("CLOSE_X = n;");
                let value = value.trim().trim_end_matches(';').trim();
                (name.trim().to_owned(), value.parse().expect("un entero"))
            })
            .collect()
    }

    /// M2 de la G2 de cierre de F4: los dos lados del `outcome` de `CloseAppDone` no se separan.
    #[test]
    fn close_outcomes_of_model_js_match_from_wire() {
        let names = ["App".to_owned()];
        let mut seen: Vec<(String, CloseReply)> = close_constants()
            .into_iter()
            .map(|(name, value)| (name, CloseReply::from_wire(value, &names)))
            .collect();
        seen.sort_by(|a, b| a.0.cmp(&b.0));
        assert_eq!(
            seen,
            [
                (
                    "AMBIGUOUS".to_owned(),
                    CloseReply::Ambiguous(vec!["App".to_owned()])
                ),
                ("ASKED".to_owned(), CloseReply::Asked("App".to_owned())),
                ("FAILED".to_owned(), CloseReply::IslandFailed),
                ("NOT_FOUND".to_owned(), CloseReply::NotFound),
                ("REFUSED".to_owned(), CloseReply::Refused("App".to_owned())),
            ]
        );
    }
}
