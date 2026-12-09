#![allow(clippy::expect_used)] // en pruebas, un fallo de preparación debe abortar con mensaje

//! #124 / T4b (RF-05, RF-07.8, RF-08.3): la firma Authenticode de `claude.exe` entra en la política.
//! Si no es la de «Anthropic, PBC», abrir Claude Code (`new`, `continue`, `resume`) pide aprobación con
//! su motivo en la tarjeta; solo `Trusted` conserva el riesgo de antes, y una firma que no se pudo
//! comprobar (`Unknown`) falla cerrado. `list_sessions` no abre nada y no mira la firma.
//!
//! La política es común: estas pruebas corren en Linux (donde `claude_sig` vale siempre `Trusted` en
//! producción) y en Windows, con el doble de `Os` de `windows_tools.rs` para el lanzamiento.

use crate::common;
use common::approve;
use common::policy_env::env_at;
use dayana::policy::approval::{ApprovedBy, describe};
use dayana::policy::risk::{ClaudeSig, PolicyEnv, Reason, Risk, classify};
use dayana::policy::{Denied, authorize};
use dayana::tools::{Action, ClaudeAction, FolderRef};
use std::path::PathBuf;

const SESSION: &str = "0b9e5a52-7c1d-4f4e-9a3b-1c2d3e4f5a6b";

/// Las firmas que NO son la esperada, con la frase de la tarjeta de cada una.
const DOUBTFUL: [(ClaudeSig, &str); 4] = [
    (ClaudeSig::Unsigned, "no está firmado"),
    (ClaudeSig::Invalid, "su firma no es válida o está dañada"),
    (
        ClaudeSig::OtherSigner,
        "lo firmó otra persona u organización",
    ),
    (ClaudeSig::Unknown, "no se pudo comprobar su firma"),
];

/// Una carpeta libre (la política la deja en `Allow`) y el entorno que la ve.
struct Free {
    _dir: Option<tempfile::TempDir>,
    folder: PathBuf,
    env: PolicyEnv,
}

fn free() -> Free {
    if cfg!(windows) {
        let folder = PathBuf::from(r"C:\Users\Public");
        return Free {
            _dir: None,
            folder,
            env: env_at("C:/prueba", 4242),
        };
    }
    let dir = tempfile::tempdir().expect("tempdir");
    let folder = dir.path().join("proyecto");
    Free {
        env: env_at(dir.path(), 4242),
        folder,
        _dir: Some(dir),
    }
}

impl Free {
    fn folder(&self) -> FolderRef {
        FolderRef::Path(self.folder.clone())
    }

    /// `new`, `continue` y `resume`: lo que abre `claude.exe`.
    fn launches(&self) -> [Action; 3] {
        [
            Action::ClaudeCode(ClaudeAction::New {
                folder: self.folder(),
            }),
            Action::ClaudeCode(ClaudeAction::Continue {
                folder: self.folder(),
            }),
            Action::ClaudeCode(ClaudeAction::Resume {
                folder: self.folder(),
                session_id: SESSION.to_owned(),
            }),
        ]
    }

    fn with_sig(&self, sig: ClaudeSig) -> PolicyEnv {
        PolicyEnv {
            claude_sig: sig,
            ..self.env.clone()
        }
    }
}

#[test]
fn claude_trusted_keeps_previous_risk() {
    let f = free();
    assert_eq!(f.env.claude_sig, ClaudeSig::Trusted, "el entorno de prueba");
    let tainted = PolicyEnv {
        tainted: true,
        ..f.with_sig(ClaudeSig::Trusted)
    };
    for a in f.launches() {
        assert_eq!(classify(&a, &f.with_sig(ClaudeSig::Trusted)), Risk::Allow);
        assert_eq!(
            classify(&a, &tainted),
            Risk::Confirm(Reason::External),
            "{a:?}"
        );
    }
}

#[test]
fn claude_unsigned_invalid_other_unknown_ask_confirm() {
    let f = free();
    for (sig, why) in DOUBTFUL {
        let env = f.with_sig(sig);
        for a in f.launches() {
            let risk = classify(&a, &env);
            assert_eq!(
                risk,
                Risk::Confirm(Reason::ClaudeSignature(sig)),
                "{sig:?}: {a:?}"
            );
            // Sin aprobación no se autoriza; con ella, sí (la aprobación la da el usuario, no el modelo).
            assert!(
                matches!(authorize(a.clone(), &env, None), Err(Denied::NotAsked)),
                "{sig:?}: {a:?}"
            );
            let ok = authorize(a.clone(), &env, approve::approved(ApprovedBy::Window));
            assert!(ok.is_ok(), "{sig:?}: {a:?}: {:?}", ok.err());
            // La tarjeta dice por qué: la frase fija, el motivo de esa firma y la pregunta, en orden.
            let text = describe(&a, &risk, "").expect("cabe en la tarjeta");
            let detail = text.detail();
            let at = |needle: &str| {
                detail
                    .find(needle)
                    .unwrap_or_else(|| panic!("{sig:?}: falta {needle:?} en {detail:?}"))
            };
            let (head, reason, ask) = (
                at("claude.exe no lleva la firma esperada de Anthropic: "),
                at(why),
                at("¿Lo abro igualmente?"),
            );
            assert!(head < reason && reason < ask, "{sig:?}: {detail:?}");
        }
    }
}

#[test]
fn claude_unknown_never_allows() {
    let f = free();
    for tainted in [false, true] {
        let env = PolicyEnv {
            tainted,
            ..f.with_sig(ClaudeSig::Unknown)
        };
        for a in f.launches() {
            let risk = classify(&a, &env);
            assert!(matches!(risk, Risk::Confirm(_)), "{risk:?}");
            assert_ne!(risk, Risk::Allow);
            // Con texto ajeno la firma dudosa sigue siendo lo que se enseña, y no se rebaja.
            assert_eq!(
                risk,
                Risk::Confirm(Reason::ClaudeSignature(ClaudeSig::Unknown)),
                "tainted={tainted}: {a:?}"
            );
        }
    }
    // Una app apagada sigue siendo `Deny`: la firma dudosa no lo rebaja a una pregunta.
    let off = PolicyEnv {
        apps_off: dayana_common::config::AppsOff::default()
            .with(dayana_common::config::App::ClaudeCode),
        ..f.with_sig(ClaudeSig::Unknown)
    };
    for a in f.launches() {
        assert!(matches!(classify(&a, &off), Risk::Deny(_)), "{a:?}");
    }
}

#[test]
fn listsessions_ignores_signature() {
    let f = free();
    let list = Action::ClaudeCode(ClaudeAction::ListSessions { folder: f.folder() });
    for sig in [
        ClaudeSig::Trusted,
        ClaudeSig::Unsigned,
        ClaudeSig::Invalid,
        ClaudeSig::OtherSigner,
        ClaudeSig::Unknown,
    ] {
        assert_eq!(classify(&list, &f.with_sig(sig)), Risk::Allow, "{sig:?}");
    }
}
