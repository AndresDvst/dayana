//! `run_command` (RF-07.1, RF-07.11, F2.4, ADR-19): de una `Authorized` al `CmdSpec` que se lanza, y
//! de la salida del proceso al texto que ve el modelo.
//!
//! - Directo, sin shell, solo lo `Allow` (`Clearance::Free`): las etapas de `split_pipeline`,
//!   cada programa en la primera ruta de `find_program` con su nombre escrito como `arg0`, y `~` y
//!   `~/` expandidos como al clasificar.
//! - Lo aprobado que no es `sudo`: `bash -f +B -c` con el texto crudo que se clasificó.
//! - `sudo` (F2-U11): solo lo que aprobó su ventana y es igual a lo que mostró, como
//!   `[pkexec, ruta absoluta, args…]`, sin shell.
//! - Siempre con el entorno mínimo de `clean_env` (CC-09.10), en la `home` con que se autorizó, con
//!   plazo y con la salida recortada del ejecutor.

use crate::exec::{CmdEnv, CmdMode, CmdOutput, CmdSpec, CommandRunner, Stage, ToolOutput};
use crate::policy::approval::{ApprovedBy, model_text};
use crate::policy::blacklist::{
    SYSTEM_PATH, classify_command, expand, find_program, segment_risks, split_pipeline,
};
use crate::policy::risk::{PolicyEnv, Reason, Risk};
use crate::policy::windows::elevate::ElevatedExe;
use crate::policy::{Authorized, Clearance};
use crate::tools::sudo_windows::Elevator;
use crate::tools::{Action, CANCELLED, Halted, blocking, done};
use dayana_common::db::Outcome;
use dayana_common::is_unsafe_char;
use std::path::PathBuf;
use std::time::Duration;
use tokio_util::sync::CancellationToken;

/// Plazo de lo que se ejecuta directo: es de lectura y debería acabar enseguida.
pub(crate) const DIRECT_TIMEOUT: Duration = Duration::from_secs(30);
/// Plazo de lo aprobado: puede ser una instalación o una compilación larga.
pub(crate) const APPROVED_TIMEOUT: Duration = Duration::from_secs(15 * 60);
/// `-f` sin comodines y `+B` sin llaves: bash ejecuta exactamente el texto que se clasificó.
const BASH: [&str; 4] = ["/usr/bin/bash", "-f", "+B", "-c"];
/// Los programas de paquetes cuyos argumentos se enseñan en la ventana `sudo`.
const APT: [&str; 2] = ["apt", "apt-get"];
/// Verbos de `apt`/`apt-get` cuyos argumentos son paquetes, para enseñarlos en la ventana `sudo`.
const APT_PACKAGE_VERBS: [&str; 3] = ["install", "remove", "purge"];
/// `pkexec` da 126 si se cerró el diálogo y 127 si no se obtuvo la autorización (pkexec(1)).
const PKEXEC_NOT_AUTHORIZED: [i32; 2] = [126, 127];
/// Lo que llega al modelo de un comando cancelado, antes de lanzarlo o mientras corría.
/// Máximo de caracteres del argv que enseña la ventana `sudo` (SEC A1 de F2-U12): la ventana lo
/// muestra entero, sin scroll, y así nunca crece más allá de la pantalla ni esconde el final.
pub const MAX_SUDO_SHOWN_CHARS: usize = 512;

/// Lo que ve la ventana de `sudo` (F2-U11): el argv ya validado, el porqué del modelo (saneado) y los
/// paquetes de `apt`/`apt-get install|remove|purge`. Solo lo construyen [`sudo_request_in`] y, en
/// Windows, `elevated` a partir de un `ElevatedExe`, así que siempre está validado (TD N2):
/// construirlo a mano no compila.
///
/// ```compile_fail,E0451
/// let _r = dayana::tools::command::SudoRequest {
///     argv: vec!["/usr/bin/bash".into()],
///     why: String::new(),
///     packages: Vec::new(),
///     lp_parameters: None,
/// };
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SudoRequest {
    argv: Vec<String>,
    why: String,
    packages: Vec<String>,
    /// Solo en Windows: la cadena exacta que recibirá el `.exe` elevado (ADR-66).
    lp_parameters: Option<String>,
}

impl SudoRequest {
    /// `[ruta absoluta, args…]`: lo mismo que se ejecuta tras `pkexec` (en Windows, por UAC).
    #[must_use]
    pub fn argv(&self) -> &[String] {
        &self.argv
    }

    #[must_use]
    pub fn why(&self) -> &str {
        &self.why
    }

    #[must_use]
    pub fn packages(&self) -> &[String] {
        &self.packages
    }

    /// La cadena de `lpParameters`; `None` en Linux, que ejecuta el argv.
    #[must_use]
    pub fn lp_parameters(&self) -> Option<&str> {
        self.lp_parameters.as_deref()
    }

    /// En Windows (W-08a): `[exe, args…]` y los `args` ya citados, solo desde un `.exe` ya validado. Los
    /// llama `tools::sudo_windows`, que comprueba los argumentos.
    pub(crate) fn elevated(exe: &ElevatedExe, args: &[String], params: String, why: &str) -> Self {
        Self {
            argv: std::iter::once(exe.path().to_owned())
                .chain(args.iter().cloned())
                .collect(),
            why: model_text(why),
            packages: Vec::new(),
            lp_parameters: Some(params),
        }
    }

    /// Para las pruebas de unidad, sin validar.
    #[cfg(test)]
    pub(crate) fn for_tests(argv: &[&str], why: &str, packages: &[&str]) -> Self {
        let owned = |v: &[&str]| v.iter().map(|s| (*s).to_owned()).collect();
        Self {
            argv: owned(argv),
            why: why.to_owned(),
            packages: owned(packages),
            lp_parameters: None,
        }
    }
}

/// Valida un `sudo <prog> <args…>` antes de pedir la aprobación (F2-U11): un solo tramo, sin
/// opciones de `sudo` ni metacaracteres, con el programa resuelto a una ruta absoluta en `dirs`
/// (el `PATH` fijo, nunca el del entorno). `Err` es el texto para el modelo. `why` es del modelo y
/// se sanea como en `describe`.
pub fn sudo_request_in(
    command: &str,
    why: &str,
    env: &PolicyEnv,
    dirs: &[PathBuf],
) -> Result<SudoRequest, String> {
    const ALONE: &str = "manda solo «sudo programa argumentos», sin |, ;, &&, $(…) ni redirecciones; \
                         no se ejecutó";
    let segments = split_pipeline(command);
    let Some([argv]) = segments.as_deref() else {
        return Err(ALONE.to_owned());
    };
    let (prog, args) = match argv.as_slice() {
        [sudo, prog, args @ ..] if sudo == "sudo" => (prog, args),
        _ => return Err(ALONE.to_owned()),
    };
    if prog.starts_with('-') {
        return Err("sudo va sin opciones: «sudo programa argumentos»; no se ejecutó".to_owned());
    }
    if prog.contains('/') {
        return Err("escribe el programa de sudo sin ruta; no se ejecutó".to_owned());
    }
    // Así el argv unido por espacios, que es lo que enseña la ventana, no es ambiguo.
    let plain = |w: &String| {
        !w.is_empty()
            && !w
                .chars()
                .any(|c| c.is_whitespace() || "'\"\\".contains(c) || is_unsafe_char(c))
    };
    if !argv.iter().all(plain) {
        return Err(
            "los argumentos de sudo no pueden llevar espacios, comillas ni caracteres de control; \
             no se ejecutó"
                .to_owned(),
        );
    }
    if APT.contains(&prog.as_str()) && args.iter().any(|a| apt_config_option(a)) {
        return Err(
            "sudo apt va sin -o, -c, --option ni --config-file: pueden ejecutar comandos como root; \
             no se ejecutó"
                .to_owned(),
        );
    }
    let found = find_program(prog, env, dirs).map_err(|e| {
        tracing::warn!(program = ?prog, error = %e, "sudo: no se pudo buscar el programa");
        "no se pudo buscar el programa de sudo; no se ejecutó".to_owned()
    })?;
    // La primera, como la buscaría `execvp`: la misma que miró la clasificación.
    let Some(path) = found.into_iter().next() else {
        return Err("el programa de sudo no está en el PATH del sistema; no se ejecutó".to_owned());
    };
    let mut shown = vec![utf8(path).map_err(str::to_owned)?];
    // Sin shell nadie expande `~`: se expande aquí, como al clasificar, y la ventana ve la ruta real.
    for arg in args {
        shown.push(if arg == "~" || arg.starts_with("~/") {
            utf8(expand(arg, env)).map_err(str::to_owned)?
        } else {
            arg.clone()
        });
    }
    // Se mide lo mismo que verá la ventana: el argv unido por espacios, con la ruta ya resuelta.
    if shown.join(" ").chars().count() > MAX_SUDO_SHOWN_CHARS {
        return Err(format!(
            "el comando de administrador es demasiado largo para mostrarlo entero (máx. \
             {MAX_SUDO_SHOWN_CHARS} caracteres); divídelo"
        ));
    }
    Ok(SudoRequest {
        packages: apt_packages(prog, args),
        argv: shown,
        why: model_text(why),
        lp_parameters: None,
    })
}

/// `-o`/`--option` y `-c`/`--config-file` cambian la configuración de apt, y con ella pueden
/// ejecutar comandos como root (`DPkg::Pre-Invoke`). apt las acepta pegadas (`-oX=y`), en un grupo
/// de cortas (`-qo`), con `=` y con las largas en mayúsculas (`--OPTION=…`), pero no abreviadas.
fn apt_config_option(arg: &str) -> bool {
    match arg.strip_prefix("--") {
        Some(long) => {
            let name = long.split_once('=').map_or(long, |(name, _)| name);
            name.eq_ignore_ascii_case("option") || name.eq_ignore_ascii_case("config-file")
        }
        None => arg
            .strip_prefix('-')
            .is_some_and(|short| short.contains(['o', 'c'])),
    }
}

/// Los paquetes de `apt`/`apt-get install|remove|purge`: lo que sigue al verbo, sin las opciones.
fn apt_packages(prog: &str, args: &[String]) -> Vec<String> {
    if !APT.contains(&prog) {
        return Vec::new();
    }
    args.iter()
        .skip_while(|a| !APT_PACKAGE_VERBS.contains(&a.as_str()))
        .skip(1)
        .filter(|a| !a.starts_with('-'))
        .cloned()
        .collect()
}

/// [`sudo_request_in`] con `SYSTEM_PATH`. En Windows, sin quien eleve: falla cerrado.
pub fn sudo_request(command: &str, why: &str, env: &PolicyEnv) -> Result<SudoRequest, String> {
    sudo_request_with(command, why, env, None)
}

/// [`sudo_request`] con quien eleva en Windows (lo da el ejecutor); en Linux no se usa.
pub(crate) fn sudo_request_with(
    command: &str,
    why: &str,
    env: &PolicyEnv,
    elevator: Option<&dyn Elevator>,
) -> Result<SudoRequest, String> {
    // `cfg!` y no `#[cfg]`, como en `run`: el código de Windows se compila y se prueba también en Linux.
    if cfg!(windows) {
        return super::sudo_windows::sudo_request(command, why, elevator);
    }
    sudo_request_in(command, why, env, &system_dirs())
}

pub(crate) fn system_dirs() -> Vec<PathBuf> {
    SYSTEM_PATH.iter().map(PathBuf::from).collect()
}

/// Ejecuta un `Confirm(Sudo)` ya autorizado por la ventana: `[pkexec, ruta absoluta, args…]` sin
/// shell. Vuelve a validar y compara con `shown`, la copia de lo que mostró la ventana que tomó el
/// turno al abrirla. `dirs` es donde se busca `pkexec` y el programa (F2-U11).
pub async fn run_sudo_in<R: CommandRunner>(
    runner: &R,
    a: &Authorized,
    cancel: &CancellationToken,
    shown: &SudoRequest,
    dirs: &[PathBuf],
) -> ToolOutput {
    // Windows no tiene `pkexec`: va por `sudo_windows` y, sin quien eleve, no lanza nada. El camino del
    // turno es `Executor::run_sudo`.
    if cfg!(windows) {
        return super::sudo_windows::run(None, a, cancel, shown).await.0;
    }
    let Action::Command(asked) = a.action() else {
        tracing::error!(
            action = a.action().kind(),
            "sudo: la acción autorizada no es un comando"
        );
        return done(Outcome::NotExecuted, "no es un comando; no se ejecutó");
    };
    // `authorize` no da otra cosa para un `sudo`, pero aquí empieza lo que corre como root. El tipo
    // asegura que hubo aprobación, no quién la dio: eso se mira aquí.
    let id = match a.clearance() {
        Clearance::Approved(Reason::Sudo, granted) if granted.by() == ApprovedBy::SudoWindow => {
            granted.id()
        }
        Clearance::Approved(..) | Clearance::Free => {
            let (risk, approval) = (a.risk(), a.approval());
            tracing::error!(?risk, ?approval, "sudo: sin la aprobación de su ventana");
            return done(
                Outcome::NotExecuted,
                "no lo aprobó la ventana de administrador; no se ejecutó",
            );
        }
    };
    // Validar y buscar `pkexec` leen el disco: fuera del hilo de tokio (G2 de U02, R M2), y «para»
    // no los espera (G2 de F2, R M1).
    let (command, why, env, search) = (
        asked.command.clone(),
        asked.why.clone(),
        a.env().clone(),
        dirs.to_vec(),
    );
    let check = move || {
        let request = sudo_request_in(&command, &why, &env, &search)?;
        // Sin `pkexec` no hay quien pida la contraseña: falla cerrado.
        const NO_PKEXEC: &str =
            "falta pkexec para pedir la contraseña de administrador; no se ejecutó";
        let found = find_program("pkexec", &env, &search).map_err(|e| {
            tracing::warn!(error = %e, "sudo: no se pudo buscar pkexec");
            NO_PKEXEC.to_owned()
        })?;
        let pkexec = found.into_iter().next().ok_or(NO_PKEXEC)?;
        Ok::<_, String>((request, utf8(pkexec)?))
    };
    let (request, pkexec) = match blocking(check, cancel, Duration::ZERO).await {
        Ok(Ok(checked)) => checked,
        Ok(Err(why)) => return done(Outcome::NotExecuted, &why),
        Err(Halted::Cancelled) => return done(Outcome::Cancelled, CANCELLED),
        Err(Halted::Failed(e)) => {
            tracing::warn!("sudo: falló la comprobación del comando: {e}");
            return done(
                Outcome::Error,
                "no se pudo comprobar el comando; no se ejecutó",
            );
        }
    };
    // Contra la copia y no la ranura: la ventana ya está cerrada para no tapar el diálogo de polkit.
    if shown.argv != request.argv {
        tracing::warn!(
            id = id.get(),
            "sudo: el comando no es el que mostró la ventana"
        );
        return done(
            Outcome::NotExecuted,
            "el comando no es el que mostró la ventana de administrador; no se ejecutó",
        );
    }
    let clean = match clean_env(a.env(), false) {
        Ok(clean) => CmdEnv::Clean(clean),
        Err(why) => {
            tracing::warn!("sudo: {why}");
            return done(Outcome::Error, format!("{why}; no se ejecutó"));
        }
    };
    let spec = CmdSpec {
        argv: std::iter::once(pkexec).chain(request.argv).collect(),
        arg0: None,
        pipe: Vec::new(),
        env: clean,
        workdir: a.env().home.clone(),
        timeout: APPROVED_TIMEOUT,
        mode: CmdMode::Approved,
        // Sin barrera (ADR-43b): con `no_new_privs`, `pkexec` no funcionaría.
        read_only: Vec::new(),
    };
    let out = runner.run(spec, cancel).await;
    let mut result = render(&out);
    if out.launch_error.is_some() {
        return result;
    }
    // shortcut: si el propio programa sale con 126/127 también cuenta como `auth_cancelada`; distinguirlo en la G3 de U12 si `pkexec` deja otra pista (stderr).
    let not_authorized = out.signal.is_none()
        && out
            .exit_code
            .is_some_and(|code| PKEXEC_NOT_AUTHORIZED.contains(&code));
    if out.left_running {
        // Corre como root: el demonio no pudo pararlo ni lo espera (`exec::supervise`); lo recoge el
        // *subreaper* cuando termine (M2).
        line(&mut result.content, SUDO_LEFT_RUNNING);
    } else if not_authorized && !out.cancelled && !out.timed_out {
        result.outcome = Outcome::AuthCancelled;
        line(
            &mut result.content,
            "[no se obtuvo la autorización de administrador: se canceló o falló]",
        );
    }
    result
}

/// Ejecuta un `run_command` ya autorizado, con el texto y el entorno que lleva `a`. Un `sudo` no:
/// va por [`run_sudo_in`], con lo que mostró su ventana.
pub(crate) async fn run<R: CommandRunner>(
    runner: &R,
    a: &Authorized,
    cancel: &CancellationToken,
) -> ToolOutput {
    // Windows no pasa por bash ni por la lista negra de Linux: otra política y el ejecutor con barrera
    // (W-07b T3). `cfg!` y no `#[cfg]`: el código de Windows se compila y se prueba también en Linux.
    if cfg!(windows) {
        return super::command_windows::windows_run(runner, a, cancel).await;
    }
    let Action::Command(line) = a.action() else {
        tracing::error!(
            action = a.action().kind(),
            "run_command: la acción autorizada no es un comando"
        );
        return done(Outcome::NotExecuted, "no es un comando; no se ejecutó");
    };
    let (command, env) = (line.command.as_str(), a.env());
    // Se clasifica otra vez justo antes de ejecutar, con el mismo entorno que al autorizar: entre
    // autorizar y ejecutar pudo cambiar el disco (un `.env` nuevo bajo un `grep -r`). Clasificar y
    // buscar el programa leen el disco: fuera del hilo de tokio (G2 de U02, R M2), y «para» no los
    // espera (G2 de F2, R M1).
    let (cmd, policy) = (command.to_owned(), env.clone());
    let check = move || {
        let risk = classify_command(&cmd, &policy);
        let stages = (risk == Risk::Allow).then(|| direct_stages(&cmd, &policy));
        // Tramo a tramo: `risk` es el peor y uno más grave taparía un `UnverifiedCommand`.
        let unverified = segment_risks(&cmd, &policy)
            .iter()
            .any(|r| matches!(r, Risk::Confirm(Reason::UnverifiedCommand) | Risk::Deny(_)));
        (risk, stages, unverified)
    };
    let (risk, stages, unverified) = match blocking(check, cancel, Duration::ZERO).await {
        Ok(checked) => checked,
        Err(Halted::Cancelled) => return done(Outcome::Cancelled, CANCELLED),
        Err(Halted::Failed(e)) => {
            tracing::warn!("run_command: falló la comprobación del comando: {e}");
            return done(
                Outcome::Error,
                "no se pudo comprobar el comando; no se ejecutó",
            );
        }
    };
    if risk != a.risk() {
        tracing::warn!(authorized = ?a.risk(), now = ?risk, "run_command: el riesgo cambió antes de ejecutar");
        return done(Outcome::Error, crate::policy::windows::wiring::RISK_CHANGED);
    }
    // CC-09.10: el agente SSH, solo para un `git` aprobado que el clasificador reconoce en todos sus
    // tramos: con `-c`, un alias, `ext::` o `--exec-path` da `UnverifiedCommand` (SEC M1, ronda 2 de
    // U06b), aunque otro riesgo lo tape (`git push | git -c x push`, `git -c x push ~/.ssh/y`).
    let ssh = matches!(a.clearance(), Clearance::Approved(..)) && !unverified && only_git(command);
    let clean = match clean_env(env, ssh) {
        Ok(clean) => CmdEnv::Clean(clean),
        Err(why) => {
            tracing::warn!("run_command: {why}");
            return done(Outcome::Error, format!("{why}; no se ejecutó"));
        }
    };
    // Tras la comprobación de arriba, `risk` es el de `a.clearance()`.
    let spec = match a.clearance() {
        // Directo solo con `Allow`: nunca pasa por una shell.
        Clearance::Free => {
            let mut stages = match stages {
                Some(Ok(stages)) => stages.into_iter(),
                Some(Err(why)) => {
                    tracing::warn!("run_command: {why}");
                    return done(Outcome::Error, format!("{why}; no se ejecutó"));
                }
                // Las etapas se preparan siempre que el riesgo es `Allow`.
                None => {
                    tracing::error!("run_command: `Allow` sin etapas preparadas");
                    return done(Outcome::Error, "no se pudo preparar el comando");
                }
            };
            let Some(first) = stages.next() else {
                return done(Outcome::Error, "el comando está vacío; no se ejecutó");
            };
            CmdSpec {
                argv: first.argv,
                arg0: first.arg0,
                pipe: stages.collect(),
                env: clean,
                workdir: env.home.clone(),
                timeout: DIRECT_TIMEOUT,
                mode: CmdMode::Capture,
                read_only: protected(env),
            }
        }
        // Antes que el brazo de bash: un `sudo` aprobado nunca pasa por una shell (TD N1).
        Clearance::Approved(Reason::Sudo, _) => {
            tracing::error!("run_command: un sudo sin lo que mostró su ventana");
            return done(
                Outcome::NotExecuted,
                "falta lo que mostró la ventana de administrador; el sudo no se ejecutó",
            );
        }
        Clearance::Approved(..) => CmdSpec {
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
            mode: CmdMode::Approved,
            read_only: protected(env),
        },
    };
    let confined = !spec.read_only.is_empty();
    let out = runner.run(spec, cancel).await;
    let mut result = render(&out);
    if confined && hit_the_barrier(&out) {
        self::line(&mut result.content, BARRIER_NOTE);
    }
    result
}

/// Lo que se añade si un comando con barrera falla por permisos: sin ella el modelo no sabe por qué
/// (la descripción de la herramienta ya no admite más texto, por los tokens).
pub const BARRIER_NOTE: &str = "Nota: run_command no puede crear, borrar ni renombrar nada \
     directamente en ~ ni en ~/.config, ni tocar la configuración de Dayana.";

/// Salió con error (no al lanzar) y el stderr habla de permisos: probablemente la barrera.
fn hit_the_barrier(out: &CmdOutput) -> bool {
    let stderr = String::from_utf8_lossy(&out.stderr);
    out.launch_error.is_none()
        && out.exit_code.is_some_and(|code| code != 0)
        && (stderr.contains("Permission denied") || stderr.contains("Permiso denegado"))
}

/// La configuración de Dayana, que `run_command` no puede escribir (ADR-43b): `config_dir` (puede
/// estar fuera de `~/.config` por `XDG_CONFIG_HOME`) y `~/.config/dayana`, sin repetir.
fn protected(env: &PolicyEnv) -> Vec<PathBuf> {
    let mut paths = vec![env.config_dir.clone()];
    let home = env.home.join(".config/dayana");
    if home != env.config_dir {
        paths.push(home);
    }
    paths
}

/// Etapas de lo que se ejecuta directo, partidas con el mismo `split_pipeline` que al clasificar.
fn direct_stages(command: &str, env: &PolicyEnv) -> Result<Vec<Stage>, &'static str> {
    let dirs = system_dirs();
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

/// La última línea de `render` si `left_running`.
pub const LEFT_RUNNING_STATUS: &str = "[no se pudo parar el comando: sigue en segundo plano]";
/// Lo que añade `run_sudo_in` tras `LEFT_RUNNING_STATUS` (y `sudo_windows`, si no se sabe cómo acabó).
pub(crate) const SUDO_LEFT_RUNNING: &str = "[el comando de administrador seguirá hasta terminar]";

/// El resultado dice que el comando sigue en segundo plano. Para `detail_json` de `actions`, que no
/// tiene un estado propio para esto: lo mira por la última línea, que solo escriben `render` y
/// `run_sudo_in` en un resultado `Error` (la salida del comando va siempre antes).
pub fn left_running(out: &ToolOutput) -> bool {
    out.outcome == Outcome::Error
        && [LEFT_RUNNING_STATUS, SUDO_LEFT_RUNNING]
            .iter()
            .any(|last| out.content.trim_end_matches('\n').ends_with(last))
}

/// Única conversión de `CmdOutput` a `ToolOutput`: stdout, stderr, el aviso «[… N bytes omitidos]» y,
/// al final, cómo acabó, mirando `launch_error` > `left_running` > `cancelled` > `timed_out` >
/// `signal` > `exit_code`.
pub fn render(out: &CmdOutput) -> ToolOutput {
    if let Some(e) = &out.launch_error {
        // Ya es breve y sin rutas; el ejecutor dejó el detalle en el registro.
        return done(Outcome::Error, e);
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
    // Ni `Cancelled` ni «se detuvo»: no se pudo parar.
    let (outcome, status) = if out.left_running {
        (Outcome::Error, Some(LEFT_RUNNING_STATUS.to_owned()))
    } else if out.cancelled {
        (Outcome::Cancelled, Some(CANCELLED.to_owned()))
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

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;

    fn env() -> PolicyEnv {
        PolicyEnv::for_tests("/home/prueba", 4242)
    }

    #[test]
    fn protected_never_comes_back_empty() {
        // Vacío sería «sin barrera» (ADR-43b): `run_command` siempre lleva al menos `config_dir`.
        let same = env();
        assert_eq!(protected(&same), vec![same.config_dir.clone()]);
        let xdg = PolicyEnv {
            config_dir: PathBuf::from("/otra/dayana"),
            ..env()
        };
        assert_eq!(
            protected(&xdg),
            vec![
                PathBuf::from("/otra/dayana"),
                xdg.home.join(".config/dayana")
            ]
        );
    }

    #[test]
    fn los_directorios_del_sudo_son_los_de_system_path_y_en_su_orden() {
        let dirs: Vec<PathBuf> = SYSTEM_PATH.iter().map(PathBuf::from).collect();
        assert_eq!(system_dirs(), dirs);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn un_homonimo_fuera_de_system_path_no_se_resuelve() {
        // PT M1: el mismo programa vale en un directorio inyectado, pero no fuera de `SYSTEM_PATH`.
        let dir = tempfile::tempdir().expect("tempdir");
        let name = "dayana-homonimo-u11";
        let path = dir.path().join(name);
        std::fs::write(&path, "").expect("crea el programa falso");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).expect("permisos");
        let command = format!("sudo {name}");
        let injected = sudo_request_in(&command, "", &env(), &[dir.path().to_path_buf()]);
        assert_eq!(
            injected.map(|r| r.argv),
            Ok(vec![path.to_string_lossy().into_owned()])
        );
        let fixed = sudo_request(&command, "", &env());
        assert!(fixed.is_err(), "{fixed:?}");
    }
}
