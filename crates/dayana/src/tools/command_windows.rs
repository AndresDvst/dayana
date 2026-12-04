//! `run_command` en Windows (W-07b, tanda 3; RF-05, RF-08.3, ADR-67 y ADR-70): de una `Authorized` al
//! `CmdSpec` que lanza el ejecutor con barrera, con la política de `policy::windows::wiring`. Sin `cfg`:
//! `run` lo llama con `cfg!(windows)` y las pruebas corren en Linux con dobles.
//!
//! - Vuelve a clasificar justo antes de ejecutar; si el riesgo cambió desde que se autorizó, no se ejecuta
//!   (el mismo error que en Linux).
//! - Fallo cerrado: sin política instalada, con `Deny` o con `sudo` (de W-08a), nada se lanza.
//! - Lo libre va en modo `Capture` con `DIRECT_TIMEOUT`; lo aprobado, en `Approved` con `APPROVED_TIMEOUT`.
//!
//! RED de W-07b T3: lo que lleva `todo!()` está sin implementar.

use crate::exec::{CmdSpec, CommandRunner, ToolOutput};
use crate::policy::Authorized;
use crate::policy::risk::Risk;
use crate::policy::windows::wiring::{self, WinPolicy};
use dayana_common::config::AppsOff;
use tokio_util::sync::CancellationToken;

/// El `run` de Windows: la política instalada y el disco de verdad.
pub(crate) async fn windows_run<R: CommandRunner>(
    runner: &R,
    a: &Authorized,
    cancel: &CancellationToken,
) -> ToolOutput {
    let crate::tools::Action::Command(line) = a.action() else {
        return crate::tools::done(
            dayana_common::db::Outcome::NotExecuted,
            "no es un comando; no se ejecutó",
        );
    };
    run_with(
        runner,
        &line.command,
        a.risk(),
        a.env().apps_off,
        wiring::get(),
        wiring::disk_exists,
        cancel,
    )
    .await
}

/// Prepara y ejecuta `line`, autorizada con el riesgo `authorized`. `Err` de [`prepare`] es lo que se le
/// devuelve al modelo sin lanzar nada.
pub(crate) async fn run_with<R: CommandRunner>(
    _runner: &R,
    _line: &str,
    _authorized: Risk,
    _apps_off: AppsOff,
    _wp: Option<&'static WinPolicy>,
    _exists: fn(&str) -> bool,
    _cancel: &CancellationToken,
) -> ToolOutput {
    todo!("W-07b T3: prepare, runner.run y render")
}

/// Todo lo previo a lanzar, puro y síncrono: sin política → error; vuelve a clasificar y compara con
/// `authorized` (`wiring::recheck`); `Deny` y `sudo` no se ejecutan; el resto, `plan_for` y
/// `command_spec` con `Capture` y `DIRECT_TIMEOUT` si `authorized` es `Allow`, o con `Approved` y
/// `APPROVED_TIMEOUT` si es una aprobación. El `Err` es el resultado ya hecho para el modelo:
/// `NotExecuted` para `sudo`, `Error` para lo demás (sin política, el texto es `wiring::NO_POLICY`; si el
/// riesgo cambió, `wiring::RISK_CHANGED`).
// RED: lo usa `run_with` al implementarse; hasta entonces nadie lo llama.
#[allow(dead_code)]
pub(crate) fn prepare(
    _line: &str,
    _authorized: Risk,
    _apps_off: AppsOff,
    _wp: Option<&WinPolicy>,
    _exists: &dyn Fn(&str) -> bool,
) -> Result<CmdSpec, ToolOutput> {
    todo!("W-07b T3: política, recheck, sudo, plan_for y command_spec")
}

#[cfg(test)]
mod tests {
    use super::super::command::{APPROVED_TIMEOUT, DIRECT_TIMEOUT};
    use super::*;
    use crate::exec::{CmdEnv, CmdMode, CmdOutput};
    use crate::policy::risk::Reason;
    use crate::policy::windows::fakes::{FakeResolver, kf, paths};
    use crate::policy::windows::wiring::{NO_POLICY, RISK_CHANGED};
    use dayana_common::config::App;
    use dayana_common::db::Outcome;
    use std::sync::Mutex;

    const CMD: &str = r"C:\Windows\System32\cmd.exe";
    const PING: &str = r"C:\Windows\System32\ping.exe";
    const UNV: Risk = Risk::Confirm(Reason::UnverifiedCommand);

    fn wp() -> WinPolicy {
        WinPolicy::new(kf(), paths(), Box::new(FakeResolver::identity()))
    }

    /// Un `&'static WinPolicy`, como el que da `wiring::get()` (la fuga es solo de la prueba).
    fn leaked() -> &'static WinPolicy {
        Box::leak(Box::new(wp()))
    }

    fn none(_: &str) -> bool {
        false
    }

    /// Solo existe `ping.exe` en System32.
    fn ping_only(p: &str) -> bool {
        p.eq_ignore_ascii_case(PING)
    }

    fn strings(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| (*s).to_owned()).collect()
    }

    fn refused(r: Result<CmdSpec, ToolOutput>) -> ToolOutput {
        match r {
            Ok(spec) => panic!("debía rechazarse y dio {spec:?}"),
            Err(out) => out,
        }
    }

    /// Un ejecutor de mentira: apunta cada `CmdSpec` y devuelve lo que se le diga.
    struct Rec {
        seen: Mutex<Vec<CmdSpec>>,
        out: CmdOutput,
    }

    impl Rec {
        fn new(stdout: &str, exit_code: i32) -> Self {
            Rec {
                seen: Mutex::new(Vec::new()),
                out: CmdOutput {
                    stdout: stdout.as_bytes().to_vec(),
                    stderr: Vec::new(),
                    discarded_bytes: 0,
                    launch_error: None,
                    signal: None,
                    exit_code: Some(exit_code),
                    timed_out: false,
                    cancelled: false,
                    left_running: false,
                },
            }
        }

        fn specs(&self) -> Vec<CmdSpec> {
            self.seen.lock().expect("cerrojo").clone()
        }
    }

    impl CommandRunner for Rec {
        async fn run(&self, spec: CmdSpec, _cancel: &CancellationToken) -> CmdOutput {
            self.seen.lock().expect("cerrojo").push(spec);
            self.out.clone()
        }
    }

    // ---- prepare ----

    #[test]
    fn lo_libre_se_prepara_por_cmd_con_captura_y_plazo_corto() {
        let spec = prepare("dir x", Risk::Allow, AppsOff::default(), Some(&wp()), &none)
            .unwrap_or_else(|e| panic!("{e:?}"));
        assert_eq!(spec.argv, strings(&[CMD, "/d", "/c", "dir", "x"]));
        assert_eq!(
            (spec.mode, spec.timeout),
            (CmdMode::Capture, DIRECT_TIMEOUT)
        );
        assert_eq!(spec.env, CmdEnv::Clean(Vec::new()));
        assert_eq!(spec.workdir, std::path::PathBuf::from(r"C:\Users\x"));
    }

    #[test]
    fn lo_aprobado_se_prepara_en_modo_aprobado_y_plazo_largo() {
        let spec = prepare("ping x", UNV, AppsOff::default(), Some(&wp()), &ping_only)
            .unwrap_or_else(|e| panic!("{e:?}"));
        assert_eq!(spec.argv, strings(&[PING, "x"]));
        assert_eq!(
            (spec.mode, spec.timeout),
            (CmdMode::Approved, APPROVED_TIMEOUT)
        );
    }

    #[test]
    fn sin_politica_no_se_prepara_nada() {
        for risk in [Risk::Allow, UNV] {
            let out = refused(prepare("dir x", risk, AppsOff::default(), None, &none));
            assert_eq!(out.outcome, Outcome::Error);
            assert_eq!(out.content, NO_POLICY);
        }
    }

    #[test]
    fn si_el_riesgo_cambio_desde_que_se_autorizo_no_se_prepara() {
        // Autorizado como libre, pero ahora es `UnverifiedCommand` (el programa ya no está, o es otro).
        let out = refused(prepare(
            "ping x",
            Risk::Allow,
            AppsOff::default(),
            Some(&wp()),
            &none,
        ));
        assert_eq!(out.outcome, Outcome::Error);
        assert_eq!(out.content, RISK_CHANGED);
        // Y al revés: se autorizó con aprobación y ahora sería libre.
        let out = refused(prepare(
            "dir x",
            UNV,
            AppsOff::default(),
            Some(&wp()),
            &none,
        ));
        assert_eq!(out.content, RISK_CHANGED);
    }

    #[test]
    fn una_app_apagada_despues_de_autorizar_no_se_prepara() {
        let out = refused(prepare(
            "gh auth status",
            UNV,
            AppsOff::default().with(App::Github),
            Some(&wp()),
            &none,
        ));
        assert_eq!(out.outcome, Outcome::Error);
        assert!(!out.content.is_empty());
    }

    #[test]
    fn un_deny_nunca_se_prepara() {
        let out = refused(prepare(
            "type secrets.bin",
            Risk::Deny("ruta prohibida"),
            AppsOff::default(),
            Some(&wp()),
            &none,
        ));
        assert_eq!(out.outcome, Outcome::Error);
    }

    #[test]
    fn el_sudo_no_se_ejecuta_en_windows_todavia() {
        let out = refused(prepare(
            "ping x",
            Risk::Confirm(Reason::Sudo),
            AppsOff::default(),
            Some(&wp()),
            &ping_only,
        ));
        assert_eq!(out.outcome, Outcome::NotExecuted);
        assert!(out.content.contains("sudo"), "{}", out.content);
    }

    #[test]
    fn lo_que_no_se_encuentra_no_se_prepara_ni_aprobado() {
        // `del` es una interna que no se ejecuta: aunque se apruebe como borrado, no hay qué lanzar.
        let out = refused(prepare(
            "del x",
            Risk::Confirm(Reason::Delete),
            AppsOff::default(),
            Some(&wp()),
            &none,
        ));
        assert_eq!(out.outcome, Outcome::Error);
        assert!(out.content.contains("del"), "{}", out.content);
    }

    // ---- run_with ----

    #[tokio::test]
    async fn run_with_lanza_el_spec_una_vez_y_devuelve_la_salida() {
        let runner = Rec::new("hola\n", 0);
        let out = run_with(
            &runner,
            "dir x",
            Risk::Allow,
            AppsOff::default(),
            Some(leaked()),
            none,
            &CancellationToken::new(),
        )
        .await;
        assert_eq!(out.outcome, Outcome::Ok);
        assert!(out.content.contains("hola"), "{}", out.content);
        let specs = runner.specs();
        assert_eq!(specs.len(), 1);
        assert_eq!(specs[0].argv, strings(&[CMD, "/d", "/c", "dir", "x"]));
    }

    #[tokio::test]
    async fn run_with_pasa_un_codigo_de_salida_distinto_de_cero_como_error() {
        let runner = Rec::new("", 1);
        let out = run_with(
            &runner,
            "dir x",
            Risk::Allow,
            AppsOff::default(),
            Some(leaked()),
            none,
            &CancellationToken::new(),
        )
        .await;
        assert_eq!(out.outcome, Outcome::Error);
        assert_eq!(out.exit_code, Some(1));
        assert!(
            out.content.contains("código de salida 1"),
            "{}",
            out.content
        );
    }

    #[tokio::test]
    async fn run_with_no_lanza_nada_si_prepare_rechaza() {
        let cases: [(&str, Risk, Option<&'static WinPolicy>); 4] = [
            ("dir x", Risk::Allow, None),
            ("ping x", Risk::Allow, Some(leaked())),
            ("ping x", Risk::Confirm(Reason::Sudo), Some(leaked())),
            ("del x", Risk::Confirm(Reason::Delete), Some(leaked())),
        ];
        for (line, risk, wp) in cases {
            let runner = Rec::new("no debería verse", 0);
            let out = run_with(
                &runner,
                line,
                risk,
                AppsOff::default(),
                wp,
                ping_only,
                &CancellationToken::new(),
            )
            .await;
            assert_ne!(out.outcome, Outcome::Ok, "{line}: {out:?}");
            assert!(!out.content.contains("no debería verse"), "{line}");
            assert!(runner.specs().is_empty(), "{line}: se lanzó algo");
        }
    }
}
