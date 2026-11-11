//! `run_command` (RF-07.1, RF-07.11, F2.4, ADR-19): de una `Authorized` al `CmdSpec` que se lanza, y
//! de la salida del proceso al texto que ve el modelo.
//!
//! - Directo, sin shell, solo lo `Allow` (aunque además se aprobara): las etapas de `split_pipeline`,
//!   cada programa en la primera ruta de `find_program` con su nombre escrito como `arg0`, y `~` y
//!   `~/` expandidos como al clasificar.
//! - Lo aprobado que no es `sudo`: `bash -f +B -c` con el texto crudo que se clasificó.
//! - `sudo` no se ejecuta todavía (F2-U11).
//! - Siempre con el entorno mínimo de `clean_env` (CC-09.10), en la `home` con que se autorizó, con
//!   plazo y con la salida recortada del ejecutor.

use crate::exec::{CmdEnv, CmdMode, CmdOutput, CmdSpec, CommandRunner, Stage, ToolOutput};
use crate::policy::Authorized;
use crate::policy::blacklist::{
    SYSTEM_PATH, classify_command, expand, find_program, segment_risks, split_pipeline,
};
use crate::policy::risk::{PolicyEnv, Reason, Risk};
use crate::tools::Action;
use dayana_common::db::Outcome;
use std::path::PathBuf;
use std::time::Duration;
use tokio_util::sync::CancellationToken;

/// Plazo de lo que se ejecuta directo: es de lectura y debería acabar enseguida.
const DIRECT_TIMEOUT: Duration = Duration::from_secs(30);
/// Plazo de lo aprobado: puede ser una instalación o una compilación larga.
const APPROVED_TIMEOUT: Duration = Duration::from_secs(15 * 60);
/// `-f` sin comodines y `+B` sin llaves: bash ejecuta exactamente el texto que se clasificó.
const BASH: [&str; 4] = ["/usr/bin/bash", "-f", "+B", "-c"];

/// Ejecuta un `run_command` ya autorizado, con el texto y el entorno que lleva `a`.
pub(crate) async fn run<R: CommandRunner>(
    runner: &R,
    a: &Authorized,
    cancel: &CancellationToken,
) -> ToolOutput {
    let Action::Command(line) = a.action() else {
        tracing::error!(action = ?a.action(), "run_command: la acción autorizada no es un comando");
        return refused(Outcome::NotExecuted, "no es un comando; no se ejecutó");
    };
    let (command, env) = (line.command.as_str(), a.env());
    // Se clasifica otra vez justo antes de ejecutar, con el mismo entorno que al autorizar: entre
    // autorizar y ejecutar pudo cambiar el disco (un `.env` nuevo bajo un `grep -r`). Clasificar y
    // buscar el programa leen el disco: fuera del hilo de tokio (G2 de U02, R M2).
    let (cmd, policy) = (command.to_owned(), env.clone());
    let checked = tokio::task::spawn_blocking(move || {
        let risk = classify_command(&cmd, &policy);
        let stages = (risk == Risk::Allow).then(|| direct_stages(&cmd, &policy));
        // Tramo a tramo: `risk` es el peor y uno más grave taparía un `UnverifiedCommand`.
        let unverified = segment_risks(&cmd, &policy)
            .iter()
            .any(|r| matches!(r, Risk::Confirm(Reason::UnverifiedCommand) | Risk::Deny(_)));
        (risk, stages, unverified)
    })
    .await;
    let (risk, stages, unverified) = match checked {
        Ok(checked) => checked,
        Err(e) => {
            tracing::warn!("run_command: falló la comprobación del comando: {e}");
            return refused(
                Outcome::Error,
                "no se pudo comprobar el comando; no se ejecutó",
            );
        }
    };
    if risk != *a.risk() {
        tracing::warn!(authorized = ?a.risk(), now = ?risk, "run_command: el riesgo cambió antes de ejecutar");
        return refused(
            Outcome::Error,
            "el riesgo del comando cambió desde que se autorizó (algo cambió en el disco); no se \
             ejecutó. Vuelve a pedirlo.",
        );
    }
    // CC-09.10: el agente SSH, solo para un `git` aprobado que el clasificador reconoce en todos sus
    // tramos: con `-c`, un alias, `ext::` o `--exec-path` da `UnverifiedCommand` (SEC M1, ronda 2 de
    // U06b), aunque otro riesgo lo tape (`git push | git -c x push`, `git -c x push ~/.ssh/y`).
    let ssh = matches!((risk, a.approval()), (Risk::Confirm(_), Some(_)))
        && !unverified
        && only_git(command);
    let clean = match clean_env(env, ssh) {
        Ok(clean) => CmdEnv::Clean(clean),
        Err(why) => {
            tracing::warn!("run_command: {why}");
            return refused(Outcome::Error, &format!("{why}; no se ejecutó"));
        }
    };
    let spec = match (risk, a.approval()) {
        // Directo solo con `Allow`, aunque además se aprobara: nunca pasa por una shell.
        (Risk::Allow, _) => {
            let mut stages = match stages {
                Some(Ok(stages)) => stages.into_iter(),
                Some(Err(why)) => {
                    tracing::warn!("run_command: {why}");
                    return refused(Outcome::Error, &format!("{why}; no se ejecutó"));
                }
                // Las etapas se preparan siempre que el riesgo es `Allow`.
                None => {
                    tracing::error!("run_command: `Allow` sin etapas preparadas");
                    return refused(Outcome::Error, "no se pudo preparar el comando");
                }
            };
            let Some(first) = stages.next() else {
                return refused(Outcome::Error, "el comando está vacío; no se ejecutó");
            };
            CmdSpec {
                argv: first.argv,
                arg0: first.arg0,
                pipe: stages.collect(),
                env: clean,
                workdir: env.home.clone(),
                timeout: DIRECT_TIMEOUT,
                mode: CmdMode::Capture,
            }
        }
        (Risk::Confirm(Reason::Sudo), _) => {
            return refused(
                Outcome::NotExecuted,
                "los comandos con sudo todavía no se ejecutan: llegan en F2-U11",
            );
        }
        (Risk::Confirm(_), Some(_)) => CmdSpec {
            argv: BASH
                .iter()
                .map(|s| (*s).to_owned())
                .chain([command.to_owned()])
                .collect(),
            arg0: None,
            pipe: Vec::new(),
            env: clean,
            workdir: env.home.clone(),
            timeout: APPROVED_TIMEOUT,
            mode: CmdMode::Capture,
        },
        // `authorize` no da ninguna de las dos: sin aprobación no se ejecuta nada.
        (Risk::Confirm(_), None) | (Risk::Deny(_), _) => {
            tracing::error!(
                ?risk,
                "run_command: una autorización imposible llegó al ejecutor"
            );
            return refused(
                Outcome::NotExecuted,
                "el comando no está aprobado; no se ejecutó",
            );
        }
    };
    render(&runner.run(spec, cancel).await)
}

/// Etapas de lo que se ejecuta directo, partidas con el mismo `split_pipeline` que al clasificar.
fn direct_stages(command: &str, env: &PolicyEnv) -> Result<Vec<Stage>, &'static str> {
    let dirs: Vec<PathBuf> = SYSTEM_PATH.iter().map(PathBuf::from).collect();
    let segments = split_pipeline(command).ok_or("no se pudo partir el comando")?;
    segments
        .into_iter()
        .map(|argv| {
            let (prog, args) = argv
                .split_first()
                .ok_or("el comando tiene un tramo vacío")?;
            let found = find_program(prog, env, &dirs).map_err(|e| {
                tracing::warn!(program = ?prog, "run_command: no se pudo buscar el programa: {e}");
                "no se pudo buscar el programa"
            })?;
            // La primera, como la buscaría `execvp`: la misma que miró la clasificación.
            let path = found
                .into_iter()
                .next()
                .ok_or("el programa no está en el PATH del sistema")?;
            let mut stage = vec![utf8(path)?];
            for arg in args {
                stage.push(if arg == "~" || arg.starts_with("~/") {
                    utf8(expand(arg, env))?
                } else {
                    arg.clone()
                });
            }
            Ok(Stage {
                argv: stage,
                arg0: Some(prog.clone()),
            })
        })
        .collect()
}

/// El comando es una tubería analizable y el programa de cada tramo, tal como se escribió, es `git`
/// (CC-09.10): `git push` por SSH necesita el agente.
fn only_git(command: &str) -> bool {
    split_pipeline(command).is_some_and(|segments| {
        segments
            .iter()
            .all(|argv| argv.first().is_some_and(|p| p == "git"))
    })
}

/// Lo único que recibe un hijo de `run_command` (CC-09.10): `HOME`, `PATH` = `SYSTEM_PATH`,
/// `TERM=dumb`, `LANG` si el demonio lo tiene y, solo con `ssh`, `SSH_AUTH_SOCK` si también la tiene.
/// Ni `SUDO_ASKPASS`, ni el bus de sesión, ni `XDG_RUNTIME_DIR`.
pub(crate) fn clean_env(env: &PolicyEnv, ssh: bool) -> Result<Vec<(String, String)>, &'static str> {
    let mut vars = vec![
        ("HOME".to_owned(), utf8(env.home.clone())?),
        ("PATH".to_owned(), SYSTEM_PATH.join(":")),
        ("TERM".to_owned(), "dumb".to_owned()),
    ];
    // Una variable que falta o no es UTF-8 no es un error: sin `LANG`, el hijo usa la configuración
    // regional C; sin `SSH_AUTH_SOCK`, ssh pide la clave o falla y lo dice.
    for name in std::iter::once("LANG").chain(ssh.then_some("SSH_AUTH_SOCK")) {
        if let Ok(value) = std::env::var(name) {
            vars.push((name.to_owned(), value));
        }
    }
    Ok(vars)
}

pub(crate) fn utf8(path: PathBuf) -> Result<String, &'static str> {
    path.into_os_string()
        .into_string()
        .map_err(|_| "una ruta del comando no es UTF-8")
}

/// Lo que no llegó a lanzarse.
fn refused(outcome: Outcome, content: &str) -> ToolOutput {
    ToolOutput {
        content: content.to_owned(),
        outcome,
        exit_code: None,
    }
}

/// Única conversión de `CmdOutput` a `ToolOutput`: stdout, stderr, el aviso «[… N bytes omitidos]» y,
/// al final, cómo acabó, mirando `launch_error` > `cancelled` > `timed_out` > `signal` > `exit_code`.
pub fn render(out: &CmdOutput) -> ToolOutput {
    if let Some(e) = &out.launch_error {
        // Ya es breve y sin rutas; el ejecutor dejó el detalle en el registro.
        return refused(Outcome::Error, e);
    }
    let mut content = String::from_utf8_lossy(&out.stdout).into_owned();
    if !out.stderr.is_empty() {
        line(&mut content, "[stderr]");
        content.push_str(&String::from_utf8_lossy(&out.stderr));
    }
    if out.discarded_bytes > 0 {
        line(
            &mut content,
            &format!("[… {} bytes omitidos]", out.discarded_bytes),
        );
    }
    let (outcome, status) = if out.cancelled {
        (Outcome::Cancelled, Some("[cancelado]".to_owned()))
    } else if out.timed_out {
        (
            Outcome::Error,
            Some("[se agotó el tiempo límite y se detuvo]".to_owned()),
        )
    } else if let Some(sig) = out.signal {
        (
            Outcome::Error,
            Some(format!("[terminó por la señal {sig}]")),
        )
    } else {
        match out.exit_code {
            Some(0) => (Outcome::Ok, None),
            Some(code) => (Outcome::Error, Some(format!("[código de salida {code}]"))),
            None => (
                Outcome::Error,
                Some("[terminó sin código de salida]".to_owned()),
            ),
        }
    };
    if let Some(status) = status {
        line(&mut content, &status);
    }
    ToolOutput {
        content,
        outcome,
        exit_code: out.exit_code,
    }
}

/// Añade `s` en su propia línea.
fn line(content: &mut String, s: &str) {
    if !content.is_empty() && !content.ends_with('\n') {
        content.push('\n');
    }
    content.push_str(s);
    content.push('\n');
}
