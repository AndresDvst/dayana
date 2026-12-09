//! `run_command` en Windows (W-07b, tanda 3; RF-05, RF-08.3, ADR-67 y ADR-70): de una `Authorized` al
//! `CmdSpec` que lanza el ejecutor con barrera, con la política de `policy::windows::wiring`. Sin `cfg`:
//! `run` lo llama con `cfg!(windows)` y las pruebas corren en Linux con dobles.
//!
//! - Vuelve a clasificar justo antes de ejecutar; si el riesgo cambió desde que se autorizó, no se ejecuta
//!   (el mismo error que en Linux).
//! - Fallo cerrado: sin política instalada, con `Deny` o con `sudo` (va por `sudo_windows`), nada se
//!   lanza.
//! - Lo libre va en modo `Unapproved` (integridad Baja, #85) con `DIRECT_TIMEOUT`; lo aprobado, en
//!   `Approved` (Media) con `APPROVED_TIMEOUT`.

use super::command::{APPROVED_TIMEOUT, DIRECT_TIMEOUT, render};
use crate::exec::{CmdMode, CmdSpec, CommandRunner, ToolOutput};
use crate::policy::Authorized;
use crate::policy::risk::{Reason, Risk};
use crate::policy::windows::command::program_name;
use crate::policy::windows::wiring::{self, WinPolicy};
use crate::tools::{CANCELLED, Halted, blocking, done};
use dayana_common::config::AppsOff;
use dayana_common::db::Outcome;
use std::time::Duration;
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
    runner: &R,
    line: &str,
    authorized: Risk,
    apps_off: AppsOff,
    wp: Option<&'static WinPolicy>,
    exists: fn(&str) -> bool,
    cancel: &CancellationToken,
) -> ToolOutput {
    // Clasificar y buscar el programa leen el disco: fuera del hilo de tokio, como en Linux.
    let line = line.to_owned();
    let prepared = blocking(
        move || prepare(&line, authorized, apps_off, wp, &exists),
        cancel,
        Duration::ZERO,
    )
    .await;
    let spec = match prepared {
        Ok(Ok(spec)) => spec,
        Ok(Err(refused)) => return refused,
        Err(Halted::Cancelled) => return done(Outcome::Cancelled, CANCELLED),
        Err(Halted::Failed(e)) => {
            tracing::warn!("run_command: falló la comprobación del comando: {e}");
            return done(
                Outcome::Error,
                "no se pudo comprobar el comando; no se ejecutó",
            );
        }
    };
    render(&runner.run(spec, cancel).await)
}

/// Todo lo previo a lanzar, puro y síncrono: sin política → error; `Deny` y `sudo` no se ejecutan; vuelve
/// a clasificar y compara con `authorized` (`wiring::recheck`); el resto, `plan_for` y `command_spec` con
/// `Unapproved` y `DIRECT_TIMEOUT` si `authorized` es `Allow`, o con `Approved` y `APPROVED_TIMEOUT` si es
/// una aprobación. El `Err` es el resultado ya hecho para el modelo: `NotExecuted` para `sudo`, `Error`
/// para lo demás (sin política, el texto es `wiring::NO_POLICY`; si el riesgo cambió,
/// `wiring::RISK_CHANGED`).
pub(crate) fn prepare(
    line: &str,
    authorized: Risk,
    apps_off: AppsOff,
    wp: Option<&WinPolicy>,
    exists: &dyn Fn(&str) -> bool,
) -> Result<CmdSpec, ToolOutput> {
    let Some(wp) = wp else {
        return Err(done(Outcome::Error, wiring::NO_POLICY));
    };
    // Un `Deny` no se ejecuta aunque la nueva clasificación coincida con él.
    if let Risk::Deny(why) = authorized {
        return Err(done(Outcome::Error, why));
    }
    // `sudo` solo sale con lo que mostró su ventana (`Executor::run_sudo`). Y un `sudo` que no se
    // clasificó como tal (comillas, `&`…) tampoco: `System32` trae `sudo.exe` y `runas.exe`.
    let first = line.split([' ', '\t']).find(|w| !w.is_empty());
    if authorized == Risk::Confirm(Reason::Sudo)
        || first.is_some_and(|w| matches!(program_name(w).as_str(), "sudo" | "runas" | "gsudo"))
    {
        return Err(done(
            Outcome::NotExecuted,
            "un sudo solo se ejecuta con su ventana de administrador, como «sudo programa \
             argumentos»; no se ejecutó",
        ));
    }
    let now = wiring::classify_action(line, wp, apps_off, exists);
    if let Err(changed) = wiring::recheck(authorized, now) {
        tracing::warn!(
            ?authorized,
            ?now,
            "run_command: el riesgo cambió antes de ejecutar"
        );
        return Err(done(Outcome::Error, changed));
    }
    let (plan, args) = wiring::plan_for(line, wp, exists);
    let program = line
        .split([' ', '\t'])
        .find(|w| !w.is_empty())
        .unwrap_or_default();
    // El modo decide la integridad del hijo (#85): solo una aprobación sigue en Media; ante la duda,
    // sin aprobación.
    let (mode, timeout) = match authorized {
        Risk::Confirm(_) => (CmdMode::Approved, APPROVED_TIMEOUT),
        Risk::Allow | Risk::Deny(_) => (CmdMode::Unapproved, DIRECT_TIMEOUT),
    };
    wiring::command_spec(program, &plan, &args, wp, mode, timeout)
        .map_err(|why| done(Outcome::Error, why))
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
    fn solo_el_run_command_sin_aprobacion_va_en_integridad_baja() {
        assert!(CmdMode::Unapproved.low_integrity());
        // Los demás lanzamientos (lo aprobado, `gh`, `pdftotext`…) no cambian (#85).
        for mode in [
            CmdMode::Capture,
            CmdMode::Approved,
            CmdMode::CaptureUpTo(1),
            CmdMode::Detached,
        ] {
            assert!(!mode.low_integrity(), "{mode:?}");
        }
    }

    #[test]
    fn lo_libre_se_prepara_por_cmd_con_captura_y_plazo_corto() {
        let spec = prepare("dir x", Risk::Allow, AppsOff::default(), Some(&wp()), &none)
            .unwrap_or_else(|e| panic!("{e:?}"));
        assert_eq!(spec.argv, strings(&[CMD, "/d", "/c", "dir", "x"]));
        assert_eq!(
            (spec.mode, spec.timeout),
            (CmdMode::Unapproved, DIRECT_TIMEOUT)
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

    /// `System32` trae `sudo.exe` y `runas.exe`: aunque la línea no se clasificara como `Sudo` (lleva
    /// comillas) y se aprobara con una ventana normal, no se lanzan.
    #[test]
    fn un_sudo_sin_analizar_tampoco_se_prepara() {
        let all = |_: &str| true;
        for line in [
            r#"sudo reg "a""#,
            r#"SUDO.EXE x "a""#,
            r#"runas /user:x "cmd""#,
            "gsudo x;y",
        ] {
            let out = refused(prepare(line, UNV, AppsOff::default(), Some(&wp()), &all));
            assert_eq!(out.outcome, Outcome::NotExecuted, "{line}");
        }
    }

    #[test]
    fn el_sudo_no_se_prepara_como_run_command() {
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
