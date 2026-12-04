//! Lanzamiento de programas del sistema: \`spec\`, \`prepare\`, entorno y \`check\`.

use super::{CANCELLED, UNCONFIRMED};
use crate::exec::{CmdEnv, CmdMode, CmdOutput, CmdSpec, ToolOutput};
use crate::policy::blacklist::{SYSTEM_PATH, find_program};
use crate::policy::risk::PolicyEnv;
use crate::tools::command::{clean_env, utf8};
use crate::tools::done;
use crate::tools::validate::clean_field;
use dayana_common::db::Outcome;
use std::env::VarError;
use std::path::PathBuf;
use std::time::Duration;

/// La ruta de `program` en `dirs` y el entorno del hijo, o el fallo con su texto fijo. `package` es
/// la pista que se da si falta el programa: «no está wpctl en el sistema (PipeWire)».
// En el hilo de tokio a propósito (G2 de F2, R M2): son `stat` sobre las 6 carpetas fijas de `SYSTEM_PATH`, en la caché de páginas; `claude_code`, que busca en `~/.local/bin`, lo llama en `blocking`.
pub(crate) fn prepare(
    program: &'static str,
    package: Option<&str>,
    env: &PolicyEnv,
    dirs: &[PathBuf],
) -> Result<(String, Vec<(String, String)>), ToolOutput> {
    let found = match find_program(program, env, dirs) {
        Ok(found) => found.into_iter().next(),
        Err(e) => {
            tracing::warn!("system: no se pudo buscar {program}: {e}");
            return Err(done(
                Outcome::Error,
                format!("no se pudo buscar {program} en el sistema"),
            ));
        }
    };
    let Some(path) = found else {
        let package = match package {
            Some(p) => format!(" ({p})"),
            None => String::new(),
        };
        return Err(done(
            Outcome::Error,
            format!("no está {program} en el sistema{package}"),
        ));
    };
    let refused = |why: &str| {
        tracing::warn!("system: no se lanzó {program}: {why}");
        done(Outcome::Error, format!("{why}; no se ejecutó"))
    };
    let mut vars = clean_env(env, false).map_err(refused)?;
    // `wpctl` busca el socket de PipeWire, y `gnome-session-quit` el bus de sesión, en
    // `XDG_RUNTIME_DIR`. `clean_env` no la pasa porque `run_command` lanza lo que pida el modelo;
    // aquí el argv es fijo. Sin ella se lanza igual: el programa falla y se dice «no se pudo …».
    match std::env::var("XDG_RUNTIME_DIR") {
        Ok(dir) => vars.push(("XDG_RUNTIME_DIR".to_owned(), dir)),
        Err(e) => tracing::warn!(
            "system: {program} va sin XDG_RUNTIME_DIR ({e}): no encontrará PipeWire ni el bus de sesión"
        ),
    }
    Ok((utf8(path).map_err(refused)?, vars))
}

pub(crate) fn spec(
    program: String,
    args: &[String],
    vars: Vec<(String, String)>,
    env: &PolicyEnv,
    timeout: Duration,
) -> CmdSpec {
    CmdSpec {
        argv: std::iter::once(program)
            .chain(args.iter().cloned())
            .collect(),
        arg0: None,
        pipe: Vec::new(),
        env: CmdEnv::Clean(vars),
        workdir: env.home.clone(),
        timeout,
        mode: CmdMode::Capture,
        read_only: Vec::new(),
    }
}

/// Los argumentos de `systemd-run` para lanzar `argv` en su propio scope de la sesión del usuario,
/// fuera del cgroup del demonio: `--user --scope --collect --quiet -- <argv…>` (D5 de F2-U17; U13 lo
/// reutiliza). `--` antes del programa: nada de `argv` se lee como opción de `systemd-run`.
pub(crate) fn in_scope(argv: Vec<String>) -> Vec<String> {
    ["--user", "--scope", "--collect", "--quiet", "--"]
        .into_iter()
        .map(str::to_owned)
        .chain(argv)
        .collect()
}

/// Lo que se pasa a los programas que lanza Dayana de entre lo que conoce el demonio (D5 de F2-U17;
/// E4 de F2-U13). Sin `TERM`, ni `LD_*` ni claves.
const LAUNCHER_VARS: [&str; 7] = [
    "HOME",
    "PATH",
    "LANG",
    "XDG_RUNTIME_DIR",
    "WAYLAND_DISPLAY",
    "DISPLAY",
    "DBUS_SESSION_BUS_ADDRESS",
];

/// Entorno de lo que se lanza (D5 de F2-U17, compartido con `desktop`): lista cerrada, en este
/// orden y solo las que `lookup` conoce, salvo `PATH`, que cae a `SYSTEM_PATH` si falta. Nunca
/// `TERM`, `LD_*` ni claves.
pub(crate) fn launcher_env(lookup: &dyn Fn(&str) -> Option<String>) -> Vec<(String, String)> {
    let vars: Vec<(String, String)> = LAUNCHER_VARS
        .iter()
        .filter_map(|&name| {
            let value = match lookup(name) {
                Some(value) => value,
                // Lo lanzado puede necesitarlo (la sesión de Claude Code usa `git` y `cargo`);
                // Dayana no lo usa para buscar nada: sus programas van por ruta absoluta.
                None if name == "PATH" => {
                    tracing::warn!(
                        "tools: el demonio no tiene PATH; lo lanzado va con el del sistema"
                    );
                    SYSTEM_PATH.join(":")
                }
                None => {
                    tracing::debug!(var = name, "tools: lo lanzado va sin esta variable");
                    return None;
                }
            };
            Some((name.to_owned(), value))
        })
        .collect();
    if !vars
        .iter()
        .any(|(k, _)| k == "WAYLAND_DISPLAY" || k == "DISPLAY")
    {
        tracing::warn!(
            "tools: el demonio no tiene WAYLAND_DISPLAY ni DISPLAY; lo lanzado no podrá abrir su ventana"
        );
    }
    vars
}

/// Una variable de `lookup` (el entorno del demonio), si la tiene y es UTF-8.
pub(crate) fn var_of(
    lookup: &dyn Fn(&str) -> Result<String, VarError>,
    name: &str,
) -> Option<String> {
    match lookup(name) {
        Ok(value) => Some(value),
        Err(VarError::NotPresent) => None,
        Err(e) => {
            tracing::warn!("tools: {name} no pasa a lo lanzado: {e}");
            None
        }
    }
}

/// `Ok` si `out` salió con 0. Si no, el texto fijo del fallo, mirando los campos en el orden de
/// [`CmdOutput`] (`launch_error` > `cancelled` > `timed_out` > `signal` > `exit_code`); el detalle,
/// saneado, va solo a `tracing`, porque lo que escribe el programa no es para el modelo. Con
/// `may_land`, el plazo vencido da [`UNCONFIRMED`] y no «no se pudo …».
pub(crate) fn check(
    out: &CmdOutput,
    program: &str,
    what: &str,
    may_land: bool,
) -> Result<(), ToolOutput> {
    let launched = out.launch_error.is_none();
    let (outcome, content) = if launched && out.cancelled {
        (Outcome::Cancelled, CANCELLED.to_owned())
    } else if launched && out.timed_out && may_land {
        (Outcome::Error, UNCONFIRMED.to_owned())
    } else if !launched || out.timed_out || out.signal.is_some() || out.exit_code != Some(0) {
        (Outcome::Error, format!("no se pudo {what}"))
    } else {
        return Ok(());
    };
    tracing::warn!(
        program,
        launch_error = ?out.launch_error.as_deref().map(clean_field),
        cancelled = out.cancelled,
        timed_out = out.timed_out,
        signal = ?out.signal,
        exit_code = ?out.exit_code,
        stdout = %clean_field(&String::from_utf8_lossy(&out.stdout)),
        stderr = %clean_field(&String::from_utf8_lossy(&out.stderr)),
        "system: {program} no acabó bien"
    );
    Err(ToolOutput {
        content,
        outcome,
        exit_code: out.exit_code,
    })
}
