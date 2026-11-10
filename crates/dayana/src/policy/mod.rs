//! Políticas de seguridad del demonio.
//!
//! `Authorized` es la única prueba de que una acción puede ejecutarse (RF-05): solo `authorize`
//! la crea, y no se puede construir fuera de este módulo ni duplicar.
//!
//! Construirlo a mano no compila:
//!
//! ```compile_fail,E0451
//! use dayana::policy::Authorized;
//! use dayana::tools::{Action, FsAction};
//! let _a = Authorized {
//!     action: Action::Fs(FsAction::List { path: std::path::PathBuf::from("/") }),
//!     risk: dayana::policy::risk::Risk::Allow,
//!     approval: None,
//!     env: dayana::policy::risk::PolicyEnv {
//!         home: std::path::PathBuf::from("/"),
//!         uid: 0,
//!         daemon_pid: 0,
//!         tainted: false,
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
//! Control positivo, con las mismas rutas `use`: esto sí compila.
//!
//! ```
//! use dayana::policy::{Authorized, Denied, authorize};
//! use dayana::policy::risk::{PolicyEnv, Risk};
//! use dayana::tools::{Action, FsAction};
//! fn control(a: Action, env: &PolicyEnv) -> Result<Authorized, Denied> {
//!     let ok = authorize(a, env, None)?;
//!     let _: &Action = ok.action();
//!     let _: &Risk = ok.risk();
//!     let _: &PolicyEnv = ok.env();
//!     Ok(ok)
//! }
//! let _ = control;
//! let _ = FsAction::Mkdir { path: std::path::PathBuf::from("/") };
//! ```

pub mod approval;
pub mod blacklist;
pub mod caller;
pub mod paths;
pub mod risk;

use crate::tools::Action;
use approval::{ApprovalId, ApprovedBy, Decision};
use risk::{PolicyEnv, Risk};

/// Acción autorizada. Campos privados; sin `Clone`, `Default` ni `Deserialize` a propósito.
#[derive(Debug)]
pub struct Authorized {
    action: Action,
    risk: Risk,
    approval: Option<(ApprovalId, ApprovedBy)>,
    env: PolicyEnv,
}

impl Authorized {
    pub fn action(&self) -> &Action {
        &self.action
    }

    pub fn risk(&self) -> &Risk {
        &self.risk
    }

    /// `None` solo si no hubo decisión, lo que únicamente autoriza una `Allow`. Una `Allow` aprobada
    /// también da `Some`.
    pub fn approval(&self) -> Option<(ApprovalId, ApprovedBy)> {
        self.approval
    }

    /// El entorno con que se clasificó: el ejecutor vuelve a clasificar y trabaja con este mismo, no
    /// con otro que pudiera diferir (G2 de U06b, TD A1).
    pub fn env(&self) -> &PolicyEnv {
        &self.env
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
    Forbidden(&'static str),
}

/// Recalcula el riesgo con `classify`: nadie le pasa uno, así que no puede recibir uno equivocado.
pub fn authorize(a: Action, env: &PolicyEnv, d: Option<Decision>) -> Result<Authorized, Denied> {
    // Cableado, no lógica: toda la decisión vive en `classify` y `decide`.
    let risk = risk::classify(&a, env);
    let approval = decide(&risk, d.as_ref())?;
    Ok(Authorized {
        action: a,
        risk,
        approval,
        env: env.clone(),
    })
}

/// Tabla de decisión pura; devuelve la aprobación que se guarda en `Authorized`.
pub(crate) fn decide(
    risk: &Risk,
    d: Option<&Decision>,
) -> Result<Option<(ApprovalId, ApprovedBy)>, Denied> {
    // Tabla de F2.1. El orden importa: `Deny` gana a todo y un «no» gana a no haber preguntado.
    match (risk, d) {
        (Risk::Deny(why), _) => Err(Denied::Forbidden(why)),
        (_, Some(Decision::Rejected)) => Err(Denied::Rejected),
        (_, Some(Decision::Expired)) => Err(Denied::Expired),
        (_, Some(Decision::Cancelled)) => Err(Denied::Cancelled),
        (Risk::Allow, None) => Ok(None),
        (Risk::Confirm(_), None) => Err(Denied::NotAsked),
        (Risk::Confirm(risk::Reason::Sudo), Some(Decision::Approved { by, .. }))
            if *by != ApprovedBy::SudoWindow =>
        {
            Err(Denied::WrongApprover)
        }
        (Risk::Allow | Risk::Confirm(_), Some(Decision::Approved { id, by })) => {
            Ok(Some((*id, *by)))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::risk::Reason;
    use super::*;

    // Cada lista va ligada a un `match` sin `_ =>`: si se añade un valor, no compila hasta incluirlo.
    const REASONS: [Reason; 9] = [
        Reason::Sudo,
        Reason::Install,
        Reason::Delete,
        Reason::WriteFile,
        Reason::GitForge,
        Reason::Power,
        Reason::ProtectedPath,
        Reason::External,
        Reason::UnverifiedCommand,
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
            Reason::Delete => 2,
            Reason::WriteFile => 3,
            Reason::GitForge => 4,
            Reason::Power => 5,
            Reason::ProtectedPath => 6,
            Reason::External => 7,
            Reason::UnverifiedCommand => 8,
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
            Decision::Approved { .. }
            | Decision::Rejected
            | Decision::Expired
            | Decision::Cancelled => {}
        }
    }

    fn id() -> ApprovalId {
        ApprovalId::new(7).expect("7 no es 0")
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

    /// Decisiones posibles: ninguna, las tres negativas y una aprobación por cada aprobador.
    fn decisions() -> Vec<Option<Decision>> {
        let mut v = vec![
            None,
            Some(Decision::Rejected),
            Some(Decision::Expired),
            Some(Decision::Cancelled),
        ];
        v.extend(
            APPROVERS
                .iter()
                .map(|&by| Some(Decision::Approved { id: id(), by })),
        );
        v
    }

    /// Tabla esperada de F2.1, escrita aparte de `decide`: primero por decisión y después por riesgo,
    /// sin guardas ni orden entre brazos. Sin `_ =>`: un `Reason` nuevo obliga a decidir quién lo aprueba.
    fn expected(
        risk: &Risk,
        d: &Option<Decision>,
    ) -> Result<Option<(ApprovalId, ApprovedBy)>, Denied> {
        let refused = |no: Denied| match risk {
            Risk::Deny(why) => Err(Denied::Forbidden(why)),
            Risk::Allow | Risk::Confirm(_) => Err(no),
        };
        match d {
            Some(Decision::Rejected) => refused(Denied::Rejected),
            Some(Decision::Expired) => refused(Denied::Expired),
            Some(Decision::Cancelled) => refused(Denied::Cancelled),
            None => match risk {
                Risk::Deny(why) => Err(Denied::Forbidden(why)),
                Risk::Allow => Ok(None),
                Risk::Confirm(_) => Err(Denied::NotAsked),
            },
            Some(Decision::Approved { id, by }) => match risk {
                Risk::Deny(why) => Err(Denied::Forbidden(why)),
                Risk::Confirm(Reason::Sudo) => match by {
                    ApprovedBy::SudoWindow => Ok(Some((*id, *by))),
                    ApprovedBy::Voice | ApprovedBy::Island | ApprovedBy::Window => {
                        Err(Denied::WrongApprover)
                    }
                },
                Risk::Allow
                | Risk::Confirm(
                    Reason::Install
                    | Reason::Delete
                    | Reason::WriteFile
                    | Reason::GitForge
                    | Reason::Power
                    | Reason::ProtectedPath
                    | Reason::External
                    | Reason::UnverifiedCommand,
                ) => Ok(Some((*id, *by))),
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
                let got = decide(risk, d.as_ref());
                assert_eq!(got, expected(risk, &d), "{risk:?} con {d:?}");
                n += 1;
            }
        }
        assert_eq!(n, 11 * 8);
    }

    #[test]
    fn deny_es_forbidden_aunque_lo_apruebe_la_ventana_sudo() {
        let d = Decision::Approved {
            id: id(),
            by: ApprovedBy::SudoWindow,
        };
        assert_eq!(
            decide(&Risk::Deny("no"), Some(&d)),
            Err(Denied::Forbidden("no"))
        );
    }

    #[test]
    fn sudo_solo_lo_aprueba_la_ventana_sudo() {
        for by in APPROVERS {
            let d = Decision::Approved { id: id(), by };
            let got = decide(&Risk::Confirm(Reason::Sudo), Some(&d));
            if by == ApprovedBy::SudoWindow {
                assert_eq!(got, Ok(Some((id(), by))));
            } else {
                assert_eq!(got, Err(Denied::WrongApprover), "{by:?}");
            }
        }
    }
}
