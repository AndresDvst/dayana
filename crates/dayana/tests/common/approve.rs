//! Aprobaciones de verdad para las pruebas de integración (G2 de F2, TD A1): un `Granted` solo sale
//! de `Approvals::answer`, así que se pide y se contesta como lo haría la ventana.
#![allow(dead_code)] // cada archivo de pruebas usa solo una parte

use dayana::policy::approval::{Approvals, ApprovedBy, Decision, describe};
use dayana::policy::risk::{Reason, Risk};
use dayana::tools::{Action, CommandLine};
use tokio_util::sync::CancellationToken;

/// La decisión que da una máquina de aprobaciones nueva cuando `by` contesta «sí» a su primera
/// petición (id 1). La petición es de `sudo` si `by` es la ventana `sudo`, la única que puede
/// contestarla; si no, normal. Lo que se describe da igual: `authorize` no lo mira.
///
/// Corre en un hilo con su propio runtime, así que vale dentro y fuera de `#[tokio::test]`.
pub fn approved_by(by: ApprovedBy) -> Decision {
    let reason = match by {
        ApprovedBy::SudoWindow => Reason::Sudo,
        ApprovedBy::Voice | ApprovedBy::Island | ApprovedBy::Window => Reason::UnverifiedCommand,
    };
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .expect("runtime de la aprobación");
        runtime.block_on(async {
            let approvals = Approvals::new();
            let action = Action::Command(CommandLine {
                command: "true".into(),
                why: String::new(),
            });
            let text = describe(&action, &Risk::Confirm(reason), "").expect("cabe en la ventana");
            let answer = |id| assert!(approvals.answer(id, by, true), "debía resolverla");
            approvals
                .request_with(text, &CancellationToken::new(), answer)
                .await
        })
    })
    .join()
    .expect("hilo de la aprobación")
}

/// [`approved_by`] como la decisión que recibe `authorize`.
pub fn approved(by: ApprovedBy) -> Option<Decision> {
    Some(approved_by(by))
}
