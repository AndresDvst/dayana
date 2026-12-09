//! Políticas de seguridad del demonio.
//!
//! `Authorized` es la única prueba de que una acción puede ejecutarse (RF-05): solo `authorize`
//! la crea, y no se puede construir fuera de este módulo ni duplicar.
//!
//! Construirlo a mano no compila:
//!
//! ```compile_fail,E0451
//! use dayana::policy::{Authorized, Clearance};
//! use dayana::tools::{Action, FsAction};
//! let _a = Authorized {
//!     action: Action::Fs(FsAction::List { path: std::path::PathBuf::from("/") }),
//!     clearance: Clearance::Free,
//!     env: dayana::policy::risk::PolicyEnv {
//!         home: std::path::PathBuf::from("/"),
//!         config_dir: std::path::PathBuf::from("/c"),
//!         data_dir: std::path::PathBuf::from("/d"),
//!         uid: 0,
//!         daemon_pid: 0,
//!         tainted: false,
//!         apps_off: dayana_common::config::AppsOff::default(),
//!     },
//! };
//! ```
//!
//! Tampoco se puede clonar:
//!
//! ```compile_fail,E0599
//! use dayana::policy::Authorized;
//! fn dup(a: &Authorized) -> Authorized {
//!     a.clone()
//! }
//! ```
//!
//! Ni fabricar una aprobación para dársela a `authorize` (G2 de F2, TD A1): `Granted` tiene los
//! campos privados…
//!
//! ```compile_fail,E0451
//! use dayana::policy::approval::{ApprovalId, ApprovedBy, Decision, Granted};
//! let id = ApprovalId::new(1).expect("1 no es 0");
//! let _d = Decision::Approved(Granted { id, by: ApprovedBy::SudoWindow });
//! ```
//!
//! …su constructor es privado…
//!
//! ```compile_fail,E0624
//! use dayana::policy::approval::{ApprovalId, ApprovedBy, Granted};
//! let id = ApprovalId::new(1).expect("1 no es 0");
//! let _g = Granted::new(id, ApprovedBy::SudoWindow);
//! ```
//!
//! …el de las pruebas solo existe dentro de las pruebas de esta crate…
//!
//! ```compile_fail,E0599
//! use dayana::policy::approval::{ApprovalId, ApprovedBy, Granted};
//! let id = ApprovalId::new(1).expect("1 no es 0");
//! let _g = Granted::for_tests(id, ApprovedBy::SudoWindow);
//! ```
//!
//! …y una que ya se tiene no se copia para gastarla dos veces:
//!
//! ```compile_fail,E0599
//! use dayana::policy::approval::Granted;
//! fn dup(g: &Granted) -> Granted {
//!     g.clone()
//! }
//! ```
//!
//! Control positivo, con las mismas rutas `use`: esto sí compila.
//!
//! ```
//! use dayana::policy::approval::{ApprovalId, ApprovedBy, Decision, Granted};
//! use dayana::policy::{Authorized, Clearance, Denied, authorize};
//! use dayana::policy::risk::{PolicyEnv, Risk};
//! use dayana::tools::{Action, FsAction};
//! fn control(a: Action, env: &PolicyEnv, d: Option<Decision>) -> Result<Authorized, Denied> {
//!     let ok = authorize(a, env, d)?;
//!     let _: &Action = ok.action();
//!     let _: Risk = ok.risk();
//!     let _: &Clearance = ok.clearance();
//!     let _: Option<(ApprovalId, ApprovedBy)> = ok.approval().map(|g: &Granted| (g.id(), g.by()));
//!     let _: &PolicyEnv = ok.env();
//!     Ok(ok)
//! }
//! let _ = control;
//! let _ = FsAction::Mkdir { path: std::path::PathBuf::from("/") };
//! ```

pub mod approval;
pub mod blacklist;
pub mod caller;
// En Windows mandan `windows::elevate::open_url_risk` y `open_path_risk`; `opens` (gio y .desktop) es solo de Linux.
#[cfg(not(windows))]
pub(crate) mod opens;
pub mod paths;
pub mod recipients;
pub mod risk;
pub mod windows;

use crate::tools::Action;
use approval::{ApprovedBy, Decision, Granted};
use risk::{PolicyEnv, Reason, Risk};

/// Por qué puede ejecutarse una [`Authorized`] (G2 de F2, TD M1): libre (`Allow`) o aprobada, con
/// su motivo y su aprobación. Así un `Confirm` sin aprobación no se puede representar.
#[derive(Debug, PartialEq, Eq)]
pub enum Clearance {
    Free,
    Approved(Reason, Granted),
}

/// Acción autorizada. Campos privados; sin `Clone`, `Default` ni `Deserialize` a propósito.
#[derive(Debug)]
pub struct Authorized {
    action: Action,
    clearance: Clearance,
    env: PolicyEnv,
}

impl Authorized {
    pub fn action(&self) -> &Action {
        &self.action
    }

    /// Sale de [`Authorized::clearance`]: `Allow` o `Confirm`, nunca `Deny`.
    pub fn risk(&self) -> Risk {
        match &self.clearance {
            Clearance::Free => Risk::Allow,
            Clearance::Approved(reason, _) => Risk::Confirm(*reason),
        }
    }

    pub fn clearance(&self) -> &Clearance {
        &self.clearance
    }

    /// La aprobación: `Some` siempre que el riesgo es `Confirm`, y solo entonces. Una `Allow` que se
    /// aprobó queda libre: la aprobación no le hace falta y no se guarda.
    pub fn approval(&self) -> Option<&Granted> {
        match &self.clearance {
            Clearance::Free => None,
            Clearance::Approved(_, granted) => Some(granted),
        }
    }

    /// El entorno con que se clasificó: el ejecutor vuelve a clasificar y trabaja con este mismo, no
    /// con otro que pudiera diferir (G2 de U06b, TD A1).
    pub fn env(&self) -> &PolicyEnv {
        &self.env
    }

    /// Sin clasificar, solo en las pruebas de unidad: las de Windows corren en Linux con dobles, y ahí
    /// `classify` usa la política de Linux.
    #[cfg(test)]
    pub(crate) fn for_tests(action: Action, clearance: Clearance, env: PolicyEnv) -> Self {
        Self {
            action,
            clearance,
            env,
        }
    }
}

/// Por qué no se autoriza una acción.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Denied {
    NotAsked,
    Rejected,
    Expired,
    Cancelled,
    WrongApprover,
    /// Solo lo produce `gate`: el modo no tiene a nadie a quien preguntar (`Approvals::rejecting`),
    /// y nadie rechazó nada. `authorize` nunca lo devuelve.
    NoApprover,
    Forbidden(&'static str),
}

/// Recalcula el riesgo con `classify`: nadie le pasa uno, así que no puede recibir uno equivocado.
/// Consume la decisión: una aprobación autoriza una sola vez. Es pública por las pruebas de
/// `crates/dayana/tests/`: en producción solo se llama a [`authorize_for`] desde `gate`.
pub fn authorize(a: Action, env: &PolicyEnv, d: Option<Decision>) -> Result<Authorized, Denied> {
    authorize_for(a, env, d, &recipients::UnverifiedRecipients::none())
}

/// Como [`authorize`], con los destinatarios que no escribió el usuario: un borrador con alguno
/// pide aprobación ([`recipients::raise`], RF-05.12).
pub fn authorize_for(
    a: Action,
    env: &PolicyEnv,
    d: Option<Decision>,
    untyped: &recipients::UnverifiedRecipients,
) -> Result<Authorized, Denied> {
    // Cableado, no lógica: toda la decisión vive en `classify`, `raise` y `decide`.
    let risk = recipients::raise(risk::classify(&a, env), &a, untyped);
    let clearance = decide(&risk, d)?;
    Ok(Authorized {
        action: a,
        clearance,
        env: env.clone(),
    })
}

/// Tabla de decisión pura; devuelve lo que se guarda en `Authorized`.
pub(crate) fn decide(risk: &Risk, d: Option<Decision>) -> Result<Clearance, Denied> {
    // Tabla de F2.1. El orden importa: `Deny` gana a todo y un «no» gana a no haber preguntado.
    match (risk, d) {
        (Risk::Deny(why), _) => Err(Denied::Forbidden(why)),
        (_, Some(Decision::Rejected)) => Err(Denied::Rejected),
        (_, Some(Decision::Expired)) => Err(Denied::Expired),
        (_, Some(Decision::Cancelled)) => Err(Denied::Cancelled),
        // Una `Allow` aprobada no necesita la aprobación: se suelta (el turno ya la apuntó para su fila).
        (Risk::Allow, None | Some(Decision::Approved(_))) => Ok(Clearance::Free),
        (Risk::Confirm(_), None) => Err(Denied::NotAsked),
        (Risk::Confirm(Reason::Sudo), Some(Decision::Approved(granted)))
            if granted.by() != ApprovedBy::SudoWindow =>
        {
            Err(Denied::WrongApprover)
        }
        (Risk::Confirm(reason), Some(Decision::Approved(granted))) => {
            Ok(Clearance::Approved(*reason, granted))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::approval::ApprovalId;
    use super::*;

    // Cada lista va ligada a un `match` sin `_ =>`: si se añade un valor, no compila hasta incluirlo.
    const REASONS: [Reason; 11] = [
        Reason::Sudo,
        Reason::Install,
        Reason::Execute,
        Reason::Delete,
        Reason::WriteFile,
        Reason::GitForge,
        Reason::Power,
        Reason::ProtectedPath,
        Reason::External,
        Reason::UnverifiedCommand,
        Reason::ClaudeSignature(risk::ClaudeSig::Unsigned),
    ];
    const APPROVERS: [ApprovedBy; 4] = [
        ApprovedBy::Voice,
        ApprovedBy::Island,
        ApprovedBy::Window,
        ApprovedBy::SudoWindow,
    ];

    fn reason_slot(r: Reason) -> usize {
        match r {
            Reason::Sudo => 0,
            Reason::Install => 1,
            Reason::Execute => 2,
            Reason::Delete => 3,
            Reason::WriteFile => 4,
            Reason::GitForge => 5,
            Reason::Power => 6,
            Reason::ProtectedPath => 7,
            Reason::External => 8,
            Reason::UnverifiedCommand => 9,
            Reason::ClaudeSignature(_) => 10,
        }
    }

    fn approver_slot(b: ApprovedBy) -> usize {
        match b {
            ApprovedBy::Voice => 0,
            ApprovedBy::Island => 1,
            ApprovedBy::Window => 2,
            ApprovedBy::SudoWindow => 3,
        }
    }

    /// Una variante por cada `Decision` posible (sin las aprobaciones, que van por `APPROVERS`).
    fn _decision_exhaustive(d: Decision) {
        match d {
            Decision::Approved(_)
            | Decision::Rejected
            | Decision::Expired
            | Decision::Cancelled => {}
        }
    }

    fn id() -> ApprovalId {
        ApprovalId::new(7).expect("7 no es 0")
    }

    fn approved(by: ApprovedBy) -> Option<Decision> {
        Some(Decision::Approved(Granted::for_tests(id(), by)))
    }

    #[test]
    fn las_listas_cubren_todos_los_valores_sin_repetir() {
        for (i, r) in REASONS.iter().enumerate() {
            assert_eq!(reason_slot(*r), i);
        }
        for (i, b) in APPROVERS.iter().enumerate() {
            assert_eq!(approver_slot(*b), i);
        }
    }

    #[test]
    fn approval_id_rechaza_el_cero() {
        assert!(ApprovalId::new(0).is_none());
        assert_eq!(ApprovalId::new(3).map(ApprovalId::get), Some(3));
    }

    /// Una decisión descrita sin gastarla: `Decision` no se copia, así que cada caso crea la suya.
    #[derive(Debug, Clone, Copy)]
    enum Asked {
        Nothing,
        Rejected,
        Expired,
        Cancelled,
        Approved(ApprovedBy),
    }

    fn make(d: Asked) -> Option<Decision> {
        match d {
            Asked::Nothing => None,
            Asked::Rejected => Some(Decision::Rejected),
            Asked::Expired => Some(Decision::Expired),
            Asked::Cancelled => Some(Decision::Cancelled),
            Asked::Approved(by) => approved(by),
        }
    }

    /// Decisiones posibles: ninguna, las tres negativas y una aprobación por cada aprobador.
    fn decisions() -> Vec<Asked> {
        let mut v = vec![
            Asked::Nothing,
            Asked::Rejected,
            Asked::Expired,
            Asked::Cancelled,
        ];
        v.extend(APPROVERS.iter().map(|&by| Asked::Approved(by)));
        v
    }

    /// Lo que se compara de una `Clearance`: `None` es libre.
    type Seen = Option<(Reason, ApprovalId, ApprovedBy)>;

    fn seen(c: &Clearance) -> Seen {
        match c {
            Clearance::Free => None,
            Clearance::Approved(reason, g) => Some((*reason, g.id(), g.by())),
        }
    }

    /// Tabla esperada de F2.1, escrita aparte de `decide`: primero por decisión y después por riesgo,
    /// sin guardas ni orden entre brazos. Sin `_ =>`: un `Reason` nuevo obliga a decidir quién lo aprueba.
    fn expected(risk: &Risk, d: Asked) -> Result<Seen, Denied> {
        let refused = |no: Denied| match risk {
            Risk::Deny(why) => Err(Denied::Forbidden(why)),
            Risk::Allow | Risk::Confirm(_) => Err(no),
        };
        match d {
            Asked::Rejected => refused(Denied::Rejected),
            Asked::Expired => refused(Denied::Expired),
            Asked::Cancelled => refused(Denied::Cancelled),
            Asked::Nothing => match risk {
                Risk::Deny(why) => Err(Denied::Forbidden(why)),
                Risk::Allow => Ok(None),
                Risk::Confirm(_) => Err(Denied::NotAsked),
            },
            Asked::Approved(by) => match risk {
                Risk::Deny(why) => Err(Denied::Forbidden(why)),
                // La aprobación de una `Allow` no se guarda: queda libre.
                Risk::Allow => Ok(None),
                Risk::Confirm(Reason::Sudo) => match by {
                    ApprovedBy::SudoWindow => Ok(Some((Reason::Sudo, id(), by))),
                    ApprovedBy::Voice | ApprovedBy::Island | ApprovedBy::Window => {
                        Err(Denied::WrongApprover)
                    }
                },
                Risk::Confirm(
                    r @ (Reason::Install
                    | Reason::Execute
                    | Reason::Delete
                    | Reason::WriteFile
                    | Reason::GitForge
                    | Reason::Power
                    | Reason::ProtectedPath
                    | Reason::External
                    | Reason::UnverifiedCommand
                    | Reason::ClaudeSignature(_)),
                ) => Ok(Some((*r, id(), by))),
            },
        }
    }

    #[test]
    fn decide_cumple_la_tabla_completa() {
        let mut risks = vec![Risk::Allow, Risk::Deny("prohibido")];
        risks.extend(REASONS.iter().map(|&r| Risk::Confirm(r)));
        let mut n = 0;
        for risk in &risks {
            for d in decisions() {
                let got = decide(risk, make(d)).map(|c| seen(&c));
                assert_eq!(got, expected(risk, d), "{risk:?} con {d:?}");
                n += 1;
            }
        }
        assert_eq!(n, 13 * 8);
    }

    #[test]
    fn deny_es_forbidden_aunque_lo_apruebe_la_ventana_sudo() {
        assert_eq!(
            decide(&Risk::Deny("no"), approved(ApprovedBy::SudoWindow)),
            Err(Denied::Forbidden("no"))
        );
    }

    #[test]
    fn sudo_solo_lo_aprueba_la_ventana_sudo() {
        for by in APPROVERS {
            let got = decide(&Risk::Confirm(Reason::Sudo), approved(by)).map(|c| seen(&c));
            if by == ApprovedBy::SudoWindow {
                assert_eq!(got, Ok(Some((Reason::Sudo, id(), by))));
            } else {
                assert_eq!(got, Err(Denied::WrongApprover), "{by:?}");
            }
        }
    }
}
