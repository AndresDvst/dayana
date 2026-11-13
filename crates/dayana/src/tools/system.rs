//! Herramientas de sistema (F2-U15a; RF-08.5, RF-08.7, RF-05.10):
//!
//! - volumen y micrófono con `wpctl` (PipeWire);
//! - bloquear y suspender (`Allow`), y apagar, reiniciar y cerrar sesión (`Confirm(Power)`), con
//!   `loginctl`, `systemctl` y `gnome-session-quit`;
//! - batería por sysfs, sin lanzar nada.
//!
//! Como `fs::trash`: el programa se busca en el `PATH` fijo del sistema, el argv es fijo y el entorno,
//! mínimo. Al modelo le llegan textos fijos; el detalle, saneado, solo va a `tracing`.

use crate::exec::{CmdEnv, CmdMode, CmdOutput, CmdSpec, CommandRunner, ToolOutput};
use crate::policy::Authorized;
use crate::policy::blacklist::{SYSTEM_PATH, find_program};
use crate::policy::risk::PolicyEnv;
use crate::tools::command::{clean_env, system_dirs, utf8};
use crate::tools::media::clean_field;
use crate::tools::{self, Action, Halted, SystemAction, blocking, done, net};
use dayana_common::db::Outcome;
use std::env::VarError;
use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio_util::sync::CancellationToken;

/// PipeWire y logind contestan en seguida: si pasa de esto, algo va mal.
const TIMEOUT: Duration = Duration::from_secs(10);
const PIPEWIRE: &str = "PipeWire";
const SINK: &str = "@DEFAULT_AUDIO_SINK@";
const SOURCE: &str = "@DEFAULT_AUDIO_SOURCE@";
/// Donde el núcleo publica las fuentes de energía.
const POWER_SUPPLY: &str = "/sys/class/power_supply";
/// Baterías que se listan como mucho: las primeras por nombre.
const MAX_BATTERIES: usize = 8;
/// Con el programa ya lanzado, la orden pudo llegar antes de cancelar.
const CANCELLED: &str = "cancelado; la orden pudo llegar a ejecutarse";
/// Una orden de energía o de sesión que vence el plazo: logind pudo recibirla ya, así que el modelo
/// no debe darla por no hecha y repetirla (SEC B3 de U15a).
pub(crate) const UNCONFIRMED: &str = "no se confirmó; pudo llegar a ejecutarse";
const MUTE_UNKNOWN: &str = "se cambió el silencio, pero no se pudo leer el estado";
const MUTE_CANCELLED: &str = "cancelado; el silencio ya se cambió";
const NO_BATTERY: &str = "este equipo no tiene batería";
const BATTERY_FAILED: &str = "no se pudo leer la batería";

/// Una orden de argv fijo: el programa, sus argumentos, lo que se dice si sale bien y lo que se
/// intentaba hacer, para «no se pudo …».
struct Order {
    program: &'static str,
    args: Vec<String>,
    done: String,
    what: &'static str,
    /// Bloquear, suspender, apagar, reiniciar o cerrar sesión, y un cambio relativo (subir, bajar o
    /// alternar el silencio), que repetido se haría dos veces: si vence el plazo, [`UNCONFIRMED`].
    may_land: bool,
}

fn order(program: &'static str, args: &[&str], done: &str, what: &'static str) -> Order {
    Order {
        program,
        args: owned(args),
        done: done.to_owned(),
        what,
        may_land: false,
    }
}

/// [`order`] de energía o de sesión.
fn session(program: &'static str, args: &[&str], done: &str, what: &'static str) -> Order {
    Order {
        may_land: true,
        ..order(program, args, done, what)
    }
}

fn owned(args: &[&str]) -> Vec<String> {
    args.iter().map(|s| (*s).to_owned()).collect()
}

/// `wpctl set-volume -l 1.0 @DEFAULT_AUDIO_SINK@ <change>`: `-l 1.0` no deja pasar del 100 %.
fn volume(change: &str, done: &str, what: &'static str) -> Order {
    order(
        "wpctl",
        &["set-volume", "-l", "1.0", SINK, change],
        done,
        what,
    )
}

/// [`run_in`] con las carpetas del sistema.
pub(crate) async fn run<R: CommandRunner>(
    runner: &R,
    a: &Authorized,
    cancel: &CancellationToken,
) -> ToolOutput {
    run_in(runner, a, cancel, &system_dirs()).await
}

/// Ejecuta la acción de sistema autorizada con el `runner`, buscando los programas (`wpctl`,
/// `loginctl`, `systemctl`, `gnome-session-quit`) en `dirs`. Wi-Fi y Bluetooth van a
/// [`net::run_in`], con las mismas carpetas.
pub async fn run_in<R: CommandRunner>(
    runner: &R,
    a: &Authorized,
    cancel: &CancellationToken,
    dirs: &[PathBuf],
) -> ToolOutput {
    let Action::System(action) = a.action() else {
        tracing::error!(
            action = a.action().kind(),
            "system: la acción autorizada no es de sistema"
        );
        return done(
            Outcome::NotExecuted,
            "no es una acción de sistema; no se ejecutó",
        );
    };
    let order = match action {
        // Relativos: repetirlos tras un plazo vencido lo cambiaría dos veces (G2 de F2, SF B5).
        SystemAction::VolumeUp => Order {
            may_land: true,
            ..volume("5%+", "volumen subido", "subir el volumen")
        },
        SystemAction::VolumeDown => Order {
            may_land: true,
            ..volume("5%-", "volumen bajado", "bajar el volumen")
        },
        // `parse` ya rechaza los negativos; más de 100 cabe en `u8`.
        SystemAction::VolumeSet { value } if *value > 100 => {
            return done(Outcome::Error, "el volumen va de 0 a 100; no se cambió");
        }
        SystemAction::VolumeSet { value } => volume(
            &format!("{value}%"),
            &format!("volumen al {value} %"),
            "cambiar el volumen",
        ),
        SystemAction::Mute => return mute(runner, a.env(), cancel, dirs).await,
        SystemAction::MicMute => order(
            "wpctl",
            &["set-mute", SOURCE, "1"],
            "micrófono silenciado",
            "silenciar el micrófono",
        ),
        SystemAction::MicUnmute => order(
            "wpctl",
            &["set-mute", SOURCE, "0"],
            "micrófono activado",
            "activar el micrófono",
        ),
        SystemAction::Lock => session(
            "loginctl",
            &["lock-session"],
            "pantalla bloqueada",
            "bloquear la pantalla",
        ),
        SystemAction::Suspend => session(
            "systemctl",
            &["suspend"],
            "suspendiendo el equipo",
            "suspender el equipo",
        ),
        // shortcut: con poweroff, reboot y logout el demonio puede morir antes de escribir su fila del registro (RF-08.3); registrarla antes de lanzar la orden en F6 (servicio y registro previo)
        SystemAction::Poweroff => session(
            "systemctl",
            &["poweroff"],
            "apagando el equipo",
            "apagar el equipo",
        ),
        SystemAction::Reboot => session(
            "systemctl",
            &["reboot"],
            "reiniciando el equipo",
            "reiniciar el equipo",
        ),
        SystemAction::Logout => session(
            "gnome-session-quit",
            &["--logout", "--no-prompt"],
            "cerrando la sesión",
            "cerrar la sesión",
        ),
        SystemAction::WifiList
        | SystemAction::WifiConnect { .. }
        | SystemAction::WifiOn
        | SystemAction::WifiOff
        | SystemAction::BtList
        | SystemAction::BtConnect { .. }
        | SystemAction::BtDisconnect { .. } => return net::run_in(runner, a, cancel, dirs).await,
        // `battery` y los procesos (`tools::process`) no lanzan nada.
        SystemAction::Battery | SystemAction::ProcessList | SystemAction::ProcessKill { .. } => {
            tracing::error!(action = ?action, "system: esta acción no se lanza por aquí");
            return done(
                Outcome::NotExecuted,
                "esta acción no va por aquí; no se ejecutó",
            );
        }
    };
    let package = (order.program == "wpctl").then_some(PIPEWIRE);
    let (program, vars) = match prepare(order.program, package, a.env(), dirs) {
        Ok(found) => found,
        Err(out) => return out,
    };
    let out = runner
        .run(spec(program, &order.args, vars, a.env(), TIMEOUT), cancel)
        .await;
    match check(&out, order.program, order.what, order.may_land) {
        Ok(()) => ToolOutput {
            content: order.done,
            outcome: Outcome::Ok,
            exit_code: out.exit_code,
        },
        Err(failed) => failed,
    }
}

/// `wpctl set-mute … toggle` y, después, `wpctl get-volume …` para decir cómo quedó.
async fn mute<R: CommandRunner>(
    runner: &R,
    env: &PolicyEnv,
    cancel: &CancellationToken,
    dirs: &[PathBuf],
) -> ToolOutput {
    let (wpctl, vars) = match prepare("wpctl", Some(PIPEWIRE), env, dirs) {
        Ok(found) => found,
        Err(out) => return out,
    };
    let toggle = spec(
        wpctl.clone(),
        &owned(&["set-mute", SINK, "toggle"]),
        vars.clone(),
        env,
        TIMEOUT,
    );
    let toggled = runner.run(toggle, cancel).await;
    // Alterna: repetirlo tras un plazo vencido lo dejaría como estaba (G2 de F2, SF B5).
    if let Err(failed) = check(&toggled, "wpctl", "cambiar el silencio", true) {
        return failed;
    }
    let read = spec(wpctl, &owned(&["get-volume", SINK]), vars, env, TIMEOUT);
    let state = runner.run(read, cancel).await;
    // El silencio ya cambió: no leer el estado no es un fallo de la orden. `check` ya dejó el
    // detalle en el registro.
    let content = match check(&state, "wpctl", "leer el volumen", false) {
        // Se canceló el turno, pero el cambio ya está hecho: que no parezca que no pasó nada.
        Err(failed) if failed.outcome == Outcome::Cancelled => {
            return ToolOutput {
                content: MUTE_CANCELLED.to_owned(),
                outcome: Outcome::Cancelled,
                exit_code: toggled.exit_code,
            };
        }
        Err(_) => MUTE_UNKNOWN,
        // `wpctl get-volume` escribe «Volume: 0.40» y, si está silenciado, « [MUTED]» detrás.
        Ok(()) => {
            let text = String::from_utf8_lossy(&state.stdout);
            if !text.starts_with("Volume:") {
                tracing::warn!(
                    stdout = %clean_field(&text),
                    "system: wpctl get-volume no dio el volumen"
                );
                MUTE_UNKNOWN
            } else if text.contains("[MUTED]") {
                "sonido silenciado"
            } else {
                "sonido activado"
            }
        }
    };
    ToolOutput {
        content: content.to_owned(),
        outcome: Outcome::Ok,
        exit_code: toggled.exit_code,
    }
}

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

/// [`battery_in`] sobre el sysfs real, en `spawn_blocking`: leer `capacity` consulta la ACPI del
/// portátil, que puede tardar, y el demonio corre en un solo hilo.
pub(crate) async fn battery(cancel: &CancellationToken) -> ToolOutput {
    // Solo lee: no hay nada hecho que esperar.
    match blocking(
        || battery_in(Path::new(POWER_SUPPLY)),
        cancel,
        Duration::ZERO,
    )
    .await
    {
        Ok(out) => out,
        Err(Halted::Cancelled) => done(Outcome::Cancelled, tools::CANCELLED),
        Err(Halted::Failed(e)) => {
            tracing::error!("system.battery: falló la tarea de lectura: {e}");
            done(Outcome::Error, BATTERY_FAILED)
        }
    }
}

/// Qué es cada fuente de `power_supply`, por su `type` y su `scope`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// Batería del equipo.
    Battery,
    /// Cargador, o batería de un periférico (`scope` = `Device`: ratón, mando, auriculares).
    Other,
    /// No se pudo saber qué es: no se leyó su `type`.
    Unreadable,
}

/// Una línea por batería de `root` (en producción, `/sys/class/power_supply`).
///
/// Una fuente que no se puede leer no aborta las demás. Pero si no se pudo leer ninguna batería y
/// algo falló, es `Error`: «no tiene batería» o un `Ok` sin un solo porcentaje serían falsos.
pub fn battery_in(root: &Path) -> ToolOutput {
    let dir = match std::fs::read_dir(root) {
        Ok(dir) => dir,
        // Sin la clase `power_supply`, el núcleo no conoce ninguna fuente de energía.
        Err(e) if e.kind() == io::ErrorKind::NotFound => return done(Outcome::Ok, NO_BATTERY),
        Err(e) => {
            tracing::warn!("system.battery: no se pudo leer {}: {e}", root.display());
            return done(Outcome::Error, BATTERY_FAILED);
        }
    };
    // Fuentes de las que no se supo qué son: alguna podría ser una batería.
    let mut unreadable = 0;
    let mut supplies = Vec::new();
    for entry in dir {
        match entry {
            Ok(entry) => {
                let name = entry.file_name();
                let kind = kind(&root.join(&name));
                if kind == Kind::Unreadable {
                    unreadable += 1;
                }
                supplies.push((name, kind));
            }
            Err(e) => {
                tracing::warn!(
                    "system.battery: no se pudo leer una entrada de {}: {e}",
                    root.display()
                );
                unreadable += 1;
            }
        }
    }
    let mut readable = 0;
    let mut lines = Vec::new();
    for name in pick(supplies) {
        let shown = clean_field(&name.to_string_lossy());
        match reading(&root.join(&name)) {
            Some(text) => {
                readable += 1;
                lines.push(format!("Batería {shown}: {text}"));
            }
            None => lines.push(format!("Batería {shown}: no se pudo leer")),
        }
    }
    // Con alguna línea, que no parezca la lista entera (G2 de F2, SF B3).
    if !lines.is_empty() && unreadable > 0 {
        lines.push(match unreadable {
            1 => "(1 fuente no se pudo leer)".to_owned(),
            n => format!("({n} fuentes no se pudieron leer)"),
        });
    }
    if readable > 0 {
        done(Outcome::Ok, lines.join("\n"))
    } else if !lines.is_empty() {
        // Todas fallaron: se dice cuáles, pero no es una respuesta.
        done(Outcome::Error, lines.join("\n"))
    } else if unreadable > 0 {
        done(Outcome::Error, BATTERY_FAILED)
    } else {
        done(Outcome::Ok, NO_BATTERY)
    }
}

/// Las baterías que se muestran: las [`MAX_BATTERIES`] primeras por nombre. Ordena antes de filtrar
/// y recortar, para que no dependa del orden en que las dé `read_dir`.
fn pick(mut supplies: Vec<(OsString, Kind)>) -> Vec<OsString> {
    supplies.sort_by(|a, b| a.0.cmp(&b.0));
    supplies
        .into_iter()
        .filter(|(_, kind)| *kind == Kind::Battery)
        .map(|(name, _)| name)
        .take(MAX_BATTERIES)
        .collect()
}

fn kind(dir: &Path) -> Kind {
    match attr(dir, "type") {
        None => Kind::Unreadable,
        Some(kind) if kind != "Battery" => Kind::Other,
        Some(_) => match read_attr(dir, "scope") {
            Ok(scope) if scope == "Device" => Kind::Other,
            Ok(_) => Kind::Battery,
            // Las de ACPI no suelen tenerlo: sin `scope`, la batería es del equipo.
            Err(e) if e.kind() == io::ErrorKind::NotFound => Kind::Battery,
            Err(e) => {
                tracing::warn!(
                    "system.battery: no se pudo leer {}/scope: {e}",
                    dir.display()
                );
                Kind::Battery
            }
        },
    }
}

/// «76 % (cargando)», o `None` si falta un valor: nunca se inventa el porcentaje.
fn reading(dir: &Path) -> Option<String> {
    let capacity = attr(dir, "capacity").and_then(|text| match text.parse::<u8>() {
        Ok(c) if c <= 100 => Some(c),
        _ => {
            tracing::warn!(capacity = %clean_field(&text), "system.battery: capacidad no válida");
            None
        }
    })?;
    let status = match attr(dir, "status")?.as_str() {
        "Charging" => "cargando",
        "Discharging" => "descargando",
        "Full" => "llena",
        "Not charging" => "sin cargar",
        _ => "estado desconocido",
    };
    Some(format!("{capacity} % ({status})"))
}

/// [`read_attr`], con el motivo del fallo al registro.
fn attr(dir: &Path, name: &str) -> Option<String> {
    match read_attr(dir, name) {
        Ok(text) => Some(text),
        Err(e) => {
            tracing::warn!(
                "system.battery: no se pudo leer {}/{name}: {e}",
                dir.display()
            );
            None
        }
    }
}

/// El valor de `dir/name`, sin el salto de línea final.
fn read_attr(dir: &Path, name: &str) -> io::Result<String> {
    std::fs::read_to_string(dir.join(name)).map(|text| text.trim().to_owned())
}

#[cfg(test)]
mod tests {
    use super::{Kind, pick};
    use std::ffi::OsString;

    #[test]
    fn pick_sorts_before_filtering_and_keeps_the_first_eight_batteries() {
        // Desordenado a propósito, con cargadores que van antes por nombre y fuentes que no son
        // del equipo o no se leyeron: no deben ocupar ninguno de los 8 huecos.
        let mut supplies: Vec<(OsString, Kind)> = [8, 3, 0, 6, 1, 7, 4, 2, 5]
            .iter()
            .map(|i| (OsString::from(format!("BAT{i}")), Kind::Battery))
            .collect();
        for (name, kind) in [
            ("AC2", Kind::Other),
            ("AC0", Kind::Other),
            ("AC1", Kind::Other),
            ("BAT00", Kind::Unreadable),
            ("BAT01", Kind::Other),
        ] {
            supplies.insert(supplies.len() / 2, (OsString::from(name), kind));
        }
        let want: Vec<OsString> = (0..8).map(|i| OsString::from(format!("BAT{i}"))).collect();
        assert_eq!(pick(supplies), want);
    }

    #[test]
    fn pick_without_batteries_is_empty() {
        let supplies = vec![
            (OsString::from("AC"), Kind::Other),
            (OsString::from("X"), Kind::Unreadable),
        ];
        assert!(pick(supplies).is_empty());
    }
}
