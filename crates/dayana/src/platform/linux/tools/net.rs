//! Wi-Fi (`nmcli`) y Bluetooth (`bluetoothctl`): F2-U16, RF-08.6.
//!
//! Como `tools::system`: el programa se busca en el `PATH` fijo del sistema, el argv es fijo y el
//! entorno, mínimo, con `LC_ALL=C` para que la salida que se lee no cambie con el idioma. El nombre
//! que da el modelo no llega nunca a los programas: a `nmcli` le llega el `uuid` de la única red
//! Wi-Fi guardada con ese nombre, y a `bluetoothctl`, la MAC del único emparejado con ese alias, tras
//! comprobar con `info` que lo está. SSID y alias son texto ajeno: pasan por `clean_field`. Nunca se
//! piden secretos (`-s`, `--show-secrets`).

use crate::exec::{CmdOutput, CommandRunner, ToolOutput};
use crate::policy::Authorized;
use crate::policy::risk::PolicyEnv;
use crate::tools::command::system_dirs;
use crate::tools::done;
use crate::tools::system::{UNCONFIRMED, check, prepare, spec};
use crate::tools::validate::clean_field;
use crate::tools::{Action, SystemAction};
use dayana_common::db::Outcome;
use dayana_common::is_unsafe_char;
use std::cmp::Reverse;
use std::path::PathBuf;
use std::time::Duration;
use tokio_util::sync::CancellationToken;

const NMCLI: &str = "nmcli";
const BLUETOOTHCTL: &str = "bluetoothctl";
/// Leer perfiles, el estado de la radio o dispositivos.
const READ: Duration = Duration::from_secs(5);
/// `device wifi list` escanea si la lista tiene más de 30 s, y eso tarda.
const WIFI_LIST: Duration = Duration::from_secs(15);
/// El `-w 25` de `nmcli`, con margen para que sea él quien diga que no pudo.
const WIFI_UP: Duration = Duration::from_secs(30);
const RADIO: Duration = Duration::from_secs(10);
/// El `--timeout 20` de `bluetoothctl`, con margen.
const BT_ORDER: Duration = Duration::from_secs(25);
/// Salidas de `nmcli` (nmcli(1), «EXIT STATUS»): 3, venció el `-w` (la orden pudo llegar); 8,
/// NetworkManager no está en marcha.
const NM_WAIT_EXPIRED: i32 = 3;
const NM_NOT_RUNNING: i32 = 8;
const MAX_NETWORKS: usize = 20;
/// Nombres o candidatos que se dan como pista cuando no hay una sola coincidencia.
const MAX_HINTS: usize = 10;
/// Más largo no es el nombre de una red que alguien diga en voz alta (decisión 4 de U16).
const MAX_NAME: usize = 64;
const WIRELESS: &str = "802-11-wireless";
const NM_DOWN: &str = "NetworkManager no está en marcha";
const NOT_UNDERSTOOD: &str = "no se pudo entender la salida de nmcli";
const BT_NOT_UNDERSTOOD: &str = "no se pudo entender la salida de bluetoothctl";
const NO_NETWORKS: &str = "no se ve ninguna red Wi-Fi";
const RADIO_UNKNOWN: &str = "no se ve ninguna red Wi-Fi (no se pudo comprobar si está encendido)";
const WIFI_DISABLED: &str = "el Wi-Fi está apagado";
const NO_ADAPTER: &str = "no hay adaptador Bluetooth";
const NO_DEVICES: &str = "no hay dispositivos Bluetooth emparejados";
const NOT_VERIFIED: &str = "no se pudo comprobar que el dispositivo esté emparejado; no se ejecutó";
/// La salida se cortó: lo buscado, o un duplicado de lo encontrado, puede estar en la parte perdida.
const TOO_LONG: &str = "la lista es demasiado larga; no se pudo comprobar";
/// Lo que se añade a una lista que se cortó.
const INCOMPLETE: &str = "\n(lista incompleta)";
/// Una lectura cancelada no deja nada hecho, al contrario que una orden.
const READ_CANCELLED: &str = "cancelado; no se cambió nada";
const WIFI_OFF: &str =
    "Wi-Fi apagado; si no hay otra conexión, Dayana no podrá hablar con el modelo hasta encenderlo";

/// [`run_in`] con las carpetas del sistema.
pub(crate) async fn run<R: CommandRunner>(
    runner: &R,
    a: &Authorized,
    cancel: &CancellationToken,
) -> ToolOutput {
    run_in(runner, a, cancel, &system_dirs()).await
}

/// Ejecuta la acción de Wi-Fi o Bluetooth autorizada, buscando `nmcli` y `bluetoothctl` en `dirs`.
pub async fn run_in<R: CommandRunner>(
    runner: &R,
    a: &Authorized,
    cancel: &CancellationToken,
    dirs: &[PathBuf],
) -> ToolOutput {
    let Action::System(action) = a.action() else {
        tracing::error!(
            action = a.action().kind(),
            "net: la acción autorizada no es de sistema"
        );
        return done(
            Outcome::NotExecuted,
            "no es una acción de sistema; no se ejecutó",
        );
    };
    let finder = Finder {
        runner,
        env: a.env(),
        cancel,
        dirs,
    };
    match handle(&finder, action).await {
        Ok(out) | Err(out) => out,
    }
}

/// Cada acción con su programa. `Err` lleva el fallo ya listo para el modelo.
async fn handle<R: CommandRunner>(
    f: &Finder<'_, R>,
    action: &SystemAction,
) -> Result<ToolOutput, ToolOutput> {
    let nmcli = || f.find(NMCLI, Some("NetworkManager"));
    let bluetoothctl = || f.find(BLUETOOTHCTL, None);
    match action {
        SystemAction::WifiList => wifi_list(&nmcli()?).await,
        SystemAction::WifiConnect { name } => {
            valid_name(name)?;
            wifi_connect(&nmcli()?, name).await
        }
        SystemAction::WifiOn => {
            radio(&nmcli()?, "on", "Wi-Fi encendido", "encender el Wi-Fi").await
        }
        // shortcut: sin otra conexión, la siguiente petición al modelo falla y Dayana no puede
        // volver a encenderlo por sí misma; se avisa en el texto. Mejorarlo cuando haya órdenes
        // locales sin modelo, es decir, un modo sin conexión.
        SystemAction::WifiOff => radio(&nmcli()?, "off", WIFI_OFF, "apagar el Wi-Fi").await,
        SystemAction::BtList => bt_list(&bluetoothctl()?).await,
        SystemAction::BtConnect { name } => bt_order(&bluetoothctl()?, name, &CONNECT).await,
        SystemAction::BtDisconnect { name } => bt_order(&bluetoothctl()?, name, &DISCONNECT).await,
        SystemAction::VolumeUp
        | SystemAction::VolumeDown
        | SystemAction::VolumeSet { .. }
        | SystemAction::Mute
        | SystemAction::MicMute
        | SystemAction::MicUnmute
        | SystemAction::Lock
        | SystemAction::Suspend
        | SystemAction::Poweroff
        | SystemAction::Reboot
        | SystemAction::Logout
        | SystemAction::ProcessList
        | SystemAction::ProcessKill { .. }
        | SystemAction::Battery => {
            tracing::error!(action = ?action, "net: esta acción no se lanza por aquí");
            Err(done(
                Outcome::NotExecuted,
                "esta acción no va por aquí; no se ejecutó",
            ))
        }
    }
}

/// Lo que hace falta para buscar y lanzar los programas de una acción.
struct Finder<'a, R> {
    runner: &'a R,
    env: &'a PolicyEnv,
    cancel: &'a CancellationToken,
    dirs: &'a [PathBuf],
}

impl<'a, R: CommandRunner> Finder<'a, R> {
    /// `program` en las carpetas, con el entorno de `system::prepare` más `LC_ALL=C`.
    fn find(
        &self,
        program: &'static str,
        package: Option<&str>,
    ) -> Result<Tool<'a, R>, ToolOutput> {
        let (path, mut vars) = prepare(program, package, self.env, self.dirs)?;
        // Los textos que se buscan en la salida («Connection successful», «No default controller»)
        // no deben cambiar con el idioma del usuario.
        vars.push(("LC_ALL".to_owned(), "C".to_owned()));
        Ok(Tool {
            runner: self.runner,
            env: self.env,
            cancel: self.cancel,
            program,
            path,
            vars,
        })
    }
}

/// Un programa ya encontrado, listo para lanzarlo con su entorno.
struct Tool<'a, R> {
    runner: &'a R,
    env: &'a PolicyEnv,
    cancel: &'a CancellationToken,
    program: &'static str,
    path: String,
    vars: Vec<(String, String)>,
}

impl<R: CommandRunner> Tool<'_, R> {
    async fn run(&self, args: &[&str], timeout: Duration) -> CmdOutput {
        let args: Vec<String> = args.iter().map(|s| (*s).to_owned()).collect();
        let spec = spec(
            self.path.clone(),
            &args,
            self.vars.clone(),
            self.env,
            timeout,
        );
        self.runner.run(spec, self.cancel).await
    }

    /// Una lectura y su salida, o el fallo con su texto.
    async fn read(
        &self,
        args: &[&str],
        timeout: Duration,
        what: &str,
    ) -> Result<CmdOutput, ToolOutput> {
        let out = self.run(args, timeout).await;
        self.check(&out, what, false)?;
        Ok(out)
    }

    /// `system::check`, con lo que cambia aquí: `may_land` solo lo llevan las órdenes, así que sin
    /// él una cancelación no dejó nada hecho; y las salidas 3 y 8 de `nmcli` tienen su texto.
    fn check(&self, out: &CmdOutput, what: &str, may_land: bool) -> Result<(), ToolOutput> {
        check(out, self.program, what, may_land).map_err(|mut failed| {
            let nm_exit = (self.program == NMCLI).then(|| exit_status(out)).flatten();
            if failed.outcome == Outcome::Cancelled && !may_land {
                failed.content = READ_CANCELLED.to_owned();
            } else if nm_exit == Some(NM_NOT_RUNNING) {
                failed.content = NM_DOWN.to_owned();
            } else if may_land && nm_exit == Some(NM_WAIT_EXPIRED) {
                failed.content = UNCONFIRMED.to_owned();
            }
            failed
        })
    }
}

/// El código con que salió el programa por su cuenta: `None` si no llegó a lanzarse, se canceló,
/// venció el plazo o lo mató una señal.
fn exit_status(out: &CmdOutput) -> Option<i32> {
    if out.launch_error.is_some() || out.cancelled || out.timed_out {
        return None;
    }
    out.exit_code
}

/// El stdout como texto y si se cortó. Si `exec` tiró bytes por pasar de su tope, la última línea
/// puede llegar a medias y no se lee: un alias o un nombre cortado no debe pasar por uno entero.
fn complete_lines(out: &CmdOutput) -> (String, bool) {
    let mut text = String::from_utf8_lossy(&out.stdout).into_owned();
    let cut = out.discarded_bytes > 0;
    if cut && !text.ends_with('\n') {
        tracing::warn!(
            discarded = out.discarded_bytes,
            "net: la salida se cortó; se ignora la última línea"
        );
        // Sin ningún salto de línea no hay ni una línea entera.
        let keep = text.rfind('\n').map_or(0, |i| i + 1);
        text.truncate(keep);
    }
    (text, cut)
}

/// Los campos de una línea de `nmcli -t`: separados por `:`, con `\:` y `\\` como escapes.
fn fields(line: &str) -> Vec<String> {
    let mut fields = Vec::new();
    let mut current = String::new();
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        match c {
            // Una `\` al final de la línea no escapa nada: se queda.
            '\\' => current.push(chars.next().unwrap_or('\\')),
            ':' => fields.push(std::mem::take(&mut current)),
            c => current.push(c),
        }
    }
    fields.push(current);
    fields
}

/// Lo que `parse` entiende de cada línea no vacía de `nmcli -t`, y cuántas no entendió. Si había
/// líneas y no se entendió ninguna, el formato no es el esperado y decir «no hay» sería falso.
fn terse<T>(
    text: &str,
    command: &str,
    parse: impl Fn(&[String]) -> Option<T>,
) -> Result<(Vec<T>, usize), ToolOutput> {
    let mut items = Vec::new();
    let mut ignored = 0;
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        match parse(&fields(line)) {
            Some(item) => items.push(item),
            None => ignored += 1,
        }
    }
    if ignored > 0 {
        tracing::warn!(ignored, "net: líneas de nmcli {command} sin entender");
        if items.is_empty() {
            return Err(done(Outcome::Error, NOT_UNDERSTOOD));
        }
    }
    Ok((items, ignored))
}

/// El aviso que va tras una lista con líneas que no se entendieron (G2 de F2, SF M3): sin él, la
/// lista parecería completa. Vacío si no hubo ninguna.
fn unparsed(ignored: usize) -> String {
    match ignored {
        0 => String::new(),
        1 => "\n(1 línea no se entendió; puede faltar alguno)".to_owned(),
        n => format!("\n({n} líneas no se entendieron; puede faltar alguno)"),
    }
}

/// `s` es `sep` entre grupos hexadecimales de esas longitudes: una MAC o un `uuid`.
fn hex_groups(s: &str, sep: char, lens: &[usize]) -> bool {
    let groups: Vec<&str> = s.split(sep).collect();
    groups.len() == lens.len()
        && groups
            .iter()
            .zip(lens)
            .all(|(g, n)| g.len() == *n && g.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// «a, b, c», saneados y como mucho [`MAX_HINTS`], con «…» si había más.
fn hints(items: &[String]) -> String {
    let mut text = items
        .iter()
        .take(MAX_HINTS)
        .map(|s| clean_field(s))
        .collect::<Vec<_>>()
        .join(", ");
    if items.len() > MAX_HINTS {
        text.push_str(", …");
    }
    text
}

// ---- Wi-Fi ----

/// Una red de `device wifi list`; con el SSID vacío, oculta.
struct Network {
    ssid: String,
    signal: u8,
    secured: bool,
    in_use: bool,
}

/// Un perfil de `connection show`.
struct Profile {
    name: String,
    uuid: String,
    kind: String,
}

async fn wifi_list<R: CommandRunner>(nm: &Tool<'_, R>) -> Result<ToolOutput, ToolOutput> {
    let out = nm
        .read(
            &[
                "-t",
                "-f",
                "IN-USE,SSID,SIGNAL,SECURITY",
                "device",
                "wifi",
                "list",
            ],
            WIFI_LIST,
            "ver las redes Wi-Fi",
        )
        .await?;
    let (text, cut) = complete_lines(&out);
    let (scan, ignored) = terse(&text, "device wifi list", network)?;
    let (networks, left_out) = strongest(scan);
    let mut content = if networks.is_empty() {
        empty_list_reason(nm).await?.to_owned()
    } else {
        networks
            .iter()
            .map(|n| {
                format!(
                    "{} · {} % · {}{}",
                    clean_field(&n.ssid),
                    n.signal,
                    if n.secured { "protegida" } else { "abierta" },
                    if n.in_use { " (conectada)" } else { "" }
                )
            })
            .collect::<Vec<_>>()
            .join("\n")
    };
    if left_out > 0 {
        content.push_str(&format!("\n(+{left_out} redes más)"));
    }
    content.push_str(&unparsed(ignored));
    if cut {
        content.push_str(INCOMPLETE);
    }
    Ok(ToolOutput {
        content,
        outcome: Outcome::Ok,
        exit_code: out.exit_code,
    })
}

/// `IN-USE:SSID:SIGNAL:SECURITY`, con la señal de 0 a 100.
fn network(fields: &[String]) -> Option<Network> {
    let [in_use, ssid, signal, security] = fields else {
        return None;
    };
    let signal = match signal.parse::<u8>() {
        Ok(s) if s <= 100 => s,
        _ => return None,
    };
    Some(Network {
        ssid: ssid.clone(),
        signal,
        // `--` en la tabla; en el modo `-t` puede llegar vacío.
        secured: !matches!(security.trim(), "" | "--"),
        in_use: in_use.trim() == "*",
    })
}

/// Las [`MAX_NETWORKS`] más fuertes, cada SSID una vez (con su señal más fuerte) y sin las ocultas,
/// que no tienen nombre al que conectarse, y cuántas quedaron fuera del tope.
fn strongest(scan: Vec<Network>) -> (Vec<Network>, usize) {
    let mut seen: Vec<Network> = Vec::new();
    for n in scan.into_iter().filter(|n| !n.ssid.is_empty()) {
        match seen.iter_mut().find(|known| known.ssid == n.ssid) {
            Some(known) => {
                known.in_use |= n.in_use;
                if n.signal > known.signal {
                    known.signal = n.signal;
                    known.secured = n.secured;
                }
            }
            None => seen.push(n),
        }
    }
    seen.sort_by_key(|n| Reverse(n.signal));
    let left_out = seen.len().saturating_sub(MAX_NETWORKS);
    seen.truncate(MAX_NETWORKS);
    (seen, left_out)
}

/// Por qué no se ve ninguna red: con la radio apagada, `device wifi list` sale vacío sin error.
async fn empty_list_reason<R: CommandRunner>(nm: &Tool<'_, R>) -> Result<&'static str, ToolOutput> {
    match nm
        .read(
            &["-t", "radio", "wifi"],
            READ,
            "ver si el Wi-Fi está encendido",
        )
        .await
    {
        Ok(out) if String::from_utf8_lossy(&out.stdout).trim() == "disabled" => Ok(WIFI_DISABLED),
        Ok(_) => Ok(NO_NETWORKS),
        Err(failed) if failed.outcome == Outcome::Cancelled => Err(failed),
        // `check` ya dejó el motivo en el registro.
        Err(_) => Ok(RADIO_UNKNOWN),
    }
}

/// El nombre que se busca entre los perfiles: no vacío, de hasta [`MAX_NAME`] caracteres y sin
/// nada de `is_unsafe_char`.
fn valid_name(name: &str) -> Result<(), ToolOutput> {
    if name.is_empty() || name.chars().count() > MAX_NAME || name.chars().any(is_unsafe_char) {
        tracing::info!(
            chars = name.chars().count(),
            "net: wifi_connect con un nombre no válido"
        );
        return Err(done(Outcome::Error, "nombre no válido; no se ejecutó"));
    }
    Ok(())
}

/// Solo a la única red Wi-Fi guardada con ese nombre exacto, por su `uuid`: `up id` buscaría el
/// nombre entre los perfiles de todos los tipos. Nunca a una red nueva ni pidiendo la contraseña.
async fn wifi_connect<R: CommandRunner>(
    nm: &Tool<'_, R>,
    name: &str,
) -> Result<ToolOutput, ToolOutput> {
    let out = nm
        .read(
            &["-t", "-f", "NAME,UUID,TYPE", "connection", "show"],
            READ,
            "ver las redes guardadas",
        )
        .await?;
    let (text, cut) = complete_lines(&out);
    let (profiles, ignored) = terse(&text, "connection show", |f| match f {
        [name, uuid, kind] => Some(Profile {
            name: name.clone(),
            uuid: uuid.clone(),
            kind: kind.clone(),
        }),
        _ => None,
    })?;
    let wireless: Vec<&Profile> = profiles.iter().filter(|p| p.kind == WIRELESS).collect();
    let found: Vec<&Profile> = wireless
        .iter()
        .copied()
        .filter(|p| p.name == name)
        .collect();
    let profile = match found.as_slice() {
        [] | [_] if cut => {
            tracing::info!(
                matches = found.len(),
                "net: wifi_connect con la lista cortada"
            );
            return Err(done(Outcome::Error, TOO_LONG));
        }
        [profile] => *profile,
        [] => {
            let mut saved: Vec<String> = Vec::new();
            for p in &wireless {
                if !saved.contains(&p.name) {
                    saved.push(p.name.clone());
                }
            }
            tracing::info!(
                saved = saved.len(),
                "net: wifi_connect sin red guardada con ese nombre"
            );
            let known = if saved.is_empty() {
                "No hay redes Wi-Fi guardadas.".to_owned()
            } else {
                format!("Redes guardadas: {}", hints(&saved))
            };
            return Err(done(
                Outcome::Error,
                format!(
                    "no hay ninguna red guardada con ese nombre; no se conectó. {known}{}",
                    unparsed(ignored)
                ),
            ));
        }
        many => {
            tracing::info!(
                matches = many.len(),
                "net: wifi_connect con varias redes guardadas con ese nombre"
            );
            return Err(done(
                Outcome::Error,
                "hay varias redes guardadas con ese nombre; no se conectó",
            ));
        }
    };
    if !hex_groups(&profile.uuid, '-', &[8, 4, 4, 4, 12]) {
        tracing::warn!(uuid = %clean_field(&profile.uuid), "net: perfil Wi-Fi sin un uuid válido");
        return Err(done(
            Outcome::Error,
            format!("{NOT_UNDERSTOOD}; no se conectó"),
        ));
    }
    let out = nm
        .run(
            &["-w", "25", "connection", "up", "uuid", &profile.uuid],
            WIFI_UP,
        )
        .await;
    nm.check(&out, &format!("conectar a {name}"), true)?;
    Ok(ToolOutput {
        content: format!("conectado a {name}"),
        outcome: Outcome::Ok,
        exit_code: out.exit_code,
    })
}

/// `nmcli radio wifi on|off`.
async fn radio<R: CommandRunner>(
    nm: &Tool<'_, R>,
    state: &str,
    done_text: &str,
    what: &str,
) -> Result<ToolOutput, ToolOutput> {
    let out = nm.run(&["radio", "wifi", state], RADIO).await;
    nm.check(&out, what, true)?;
    Ok(ToolOutput {
        content: done_text.to_owned(),
        outcome: Outcome::Ok,
        exit_code: out.exit_code,
    })
}

// ---- Bluetooth ----

/// Un dispositivo emparejado: la MAC ya validada y el alias tal cual (texto ajeno).
struct Device {
    mac: String,
    alias: String,
}

impl Device {
    /// «alias (MAC)», saneado.
    fn label(&self) -> String {
        format!("{} ({})", clean_field(&self.alias), self.mac)
    }
}

/// Lo que cambia entre conectar y desconectar.
struct BtOrder {
    arg: &'static str,
    /// Cómo empieza, en minúsculas, la línea con que `bluetoothctl` dice que lo hizo.
    success: &'static str,
    done: &'static str,
    what: &'static str,
    not_done: &'static str,
}

const CONNECT: BtOrder = BtOrder {
    arg: "connect",
    success: "connection successful",
    done: "conectado a",
    what: "conectar a",
    not_done: "no se conectó",
};

const DISCONNECT: BtOrder = BtOrder {
    arg: "disconnect",
    success: "successful disconnected",
    done: "desconectado de",
    what: "desconectar de",
    not_done: "no se desconectó",
};

async fn bt_list<R: CommandRunner>(bt: &Tool<'_, R>) -> Result<ToolOutput, ToolOutput> {
    let (devices, cut, ignored) = paired(bt).await?;
    let mut content = if devices.is_empty() {
        NO_DEVICES.to_owned()
    } else {
        let lines: Vec<String> = devices.iter().map(Device::label).collect();
        lines.join("\n")
    };
    content.push_str(&unparsed(ignored));
    if cut {
        content.push_str(INCOMPLETE);
    }
    Ok(done(Outcome::Ok, content))
}

/// `bluetoothctl devices Paired`, si su salida se cortó y cuántas líneas `Device ` no se entendieron,
/// o el fallo con su texto. Si no se entendió ninguna, decir «no hay» sería falso: es un fallo.
async fn paired<R: CommandRunner>(
    bt: &Tool<'_, R>,
) -> Result<(Vec<Device>, bool, usize), ToolOutput> {
    let out = bt.run(&["devices", "Paired"], READ).await;
    let no_controller = says_no_controller(&out);
    if let Err(mut failed) = bt.check(&out, "ver los dispositivos Bluetooth", false) {
        if no_controller && exit_status(&out).is_some() {
            failed.content = NO_ADAPTER.to_owned();
        }
        return Err(failed);
    }
    if no_controller {
        tracing::warn!("net: bluetoothctl no encuentra ningún adaptador");
        return Err(done(Outcome::Error, NO_ADAPTER));
    }
    let (text, cut) = complete_lines(&out);
    let (devices, ignored) = devices(&text);
    if devices.is_empty() && ignored > 0 {
        return Err(done(Outcome::Error, BT_NOT_UNDERSTOOD));
    }
    Ok((devices, cut, ignored))
}

/// «No default controller» en una línea de `bluetoothctl` que no es la de un dispositivo: en esa
/// iría dentro del alias, que es texto ajeno.
fn says_no_controller(out: &CmdOutput) -> bool {
    [&out.stdout, &out.stderr].iter().any(|bytes| {
        String::from_utf8_lossy(bytes)
            .lines()
            .any(|l| !l.starts_with("Device ") && l.contains("No default controller"))
    })
}

/// Las líneas `Device <MAC> <alias>` y cuántas `Device ` no se entendieron. Las demás son ruido de
/// `bluetoothctl` (`[CHG] …`, avisos, *prompts*); una línea `Device ` que no se entiende se descarta
/// con un aviso.
fn devices(text: &str) -> (Vec<Device>, usize) {
    let mut ignored = 0;
    let devices = text
        .lines()
        .filter_map(|line| {
            let rest = line.strip_prefix("Device ")?;
            match rest.split_once(' ') {
                Some((mac, alias)) if hex_groups(mac, ':', &[2; 6]) => Some(Device {
                    mac: mac.to_owned(),
                    alias: alias.to_owned(),
                }),
                _ => {
                    ignored += 1;
                    None
                }
            }
        })
        .collect();
    if ignored > 0 {
        tracing::warn!(ignored, "net: dispositivos Bluetooth sin entender");
    }
    (devices, ignored)
}

/// Conecta o desconecta el único emparejado con ese alias, sin distinguir mayúsculas.
async fn bt_order<R: CommandRunner>(
    bt: &Tool<'_, R>,
    name: &str,
    order: &BtOrder,
) -> Result<ToolOutput, ToolOutput> {
    let (devices, cut, ignored) = paired(bt).await?;
    let wanted = name.to_lowercase();
    let found: Vec<&Device> = devices
        .iter()
        .filter(|d| d.alias.to_lowercase() == wanted)
        .collect();
    let device = match found.as_slice() {
        [] | [_] if cut => {
            tracing::info!(
                matches = found.len(),
                "net: bt_{} con la lista cortada",
                order.arg
            );
            return Err(done(Outcome::Error, TOO_LONG));
        }
        [device] => *device,
        [] => {
            tracing::info!(
                paired = devices.len(),
                "net: bt_{} sin dispositivo con ese nombre",
                order.arg
            );
            let known = if devices.is_empty() {
                "No hay dispositivos emparejados.".to_owned()
            } else {
                let labels: Vec<String> = devices.iter().map(Device::label).collect();
                format!("Emparejados: {}", hints(&labels))
            };
            return Err(done(
                Outcome::Error,
                format!(
                    "no hay ningún dispositivo emparejado con ese nombre; {}. {known}{}",
                    order.not_done,
                    unparsed(ignored)
                ),
            ));
        }
        many => {
            tracing::info!(
                matches = many.len(),
                "net: bt_{} con varios dispositivos con ese nombre",
                order.arg
            );
            let labels: Vec<String> = many.iter().map(|d| d.label()).collect();
            return Err(done(
                Outcome::Error,
                format!(
                    "hay varios dispositivos emparejados con ese nombre; {}: {}",
                    order.not_done,
                    hints(&labels)
                ),
            ));
        }
    };
    verify_paired(bt, &device.mac).await?;
    let alias = clean_field(&device.alias);
    let what = format!("{} {alias}", order.what);
    let out = bt
        .run(&["--timeout", "20", order.arg, &device.mac], BT_ORDER)
        .await;
    bt.check(&out, &what, true)?;
    let stdout = String::from_utf8_lossy(&out.stdout);
    if own_lines(&stdout).any(|l| l.starts_with(order.success)) {
        return Ok(ToolOutput {
            content: format!("{} {alias}", order.done),
            outcome: Outcome::Ok,
            exit_code: out.exit_code,
        });
    }
    tracing::warn!(
        stdout = %clean_field(&stdout),
        "net: bluetoothctl {} salió con 0 sin decir que lo hizo",
        order.arg
    );
    // Con `--timeout`, `bluetoothctl` puede salir con 0 sin terminar: sin un «Failed to», la orden
    // pudo llegar.
    let content = if own_lines(&stdout).any(|l| l.starts_with("failed to")) {
        format!("no se pudo {what}")
    } else {
        UNCONFIRMED.to_owned()
    };
    Err(ToolOutput {
        content,
        outcome: Outcome::Error,
        exit_code: out.exit_code,
    })
}

/// Las líneas de `bluetoothctl`, sin espacios al principio y en minúsculas, para buscar con qué
/// empiezan. Así no cuentan las de eventos (`[CHG] Device … <alias>`) ni las de un dispositivo, que
/// empiezan por `[` o `Device ` y llevan su alias, texto ajeno.
fn own_lines(text: &str) -> impl Iterator<Item = String> {
    text.lines().map(|l| l.trim_start().to_lowercase())
}

/// `bluetoothctl info <MAC>`: la primera línea `Device ` es la de esa MAC y hay **una sola**
/// `Paired: yes`. Un alias con saltos de línea puede falsificar una línea `Device …` en la lista con
/// la MAC de un dispositivo sin emparejar, o una `Paired:` en `info`; con dos `Paired:` no se sabe
/// cuál es la buena (SEC M1 de U16). La primera `Device ` es la de `bluetoothctl`: el alias va
/// después; delante solo puede haber avisos suyos («Agent registered»).
async fn verify_paired<R: CommandRunner>(bt: &Tool<'_, R>, mac: &str) -> Result<(), ToolOutput> {
    let out = bt
        .read(
            &["info", mac],
            READ,
            "comprobar que el dispositivo esté emparejado",
        )
        .await
        .map_err(|mut failed| {
            if failed.outcome == Outcome::Error {
                failed.content = NOT_VERIFIED.to_owned();
            }
            failed
        })?;
    let (text, cut) = complete_lines(&out);
    let first = text
        .lines()
        .find_map(|l| l.strip_prefix("Device "))
        .and_then(|l| l.strip_prefix(mac));
    // Tras la MAC puede ir el tipo de dirección: «Device AA:… (public)».
    let same_device = first.is_some_and(|rest| rest.is_empty() || rest.starts_with(' '));
    let paired: Vec<&str> = text
        .lines()
        .filter_map(|l| l.trim_start().strip_prefix("Paired:"))
        .collect();
    if cut || !same_device || !matches!(paired.as_slice(), [value] if value.trim() == "yes") {
        tracing::info!(
            cut,
            same_device,
            paired_lines = paired.len(),
            "net: bluetoothctl info no confirma que esté emparejado"
        );
        return Err(done(Outcome::Error, NOT_VERIFIED));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{complete_lines, fields};
    use crate::exec::CmdOutput;

    #[test]
    fn fields_unescape_colons_and_backslashes() {
        assert_eq!(fields(r"*:Ofi\: 2:a\\b:"), ["*", "Ofi: 2", r"a\b", ""]);
        assert_eq!(fields(r"fin\"), [r"fin\"]);
    }

    #[test]
    fn a_cut_last_line_is_dropped_only_if_bytes_were_discarded() {
        let out = |stdout: &str, discarded_bytes| CmdOutput {
            stdout: stdout.as_bytes().to_vec(),
            stderr: Vec::new(),
            discarded_bytes,
            launch_error: None,
            signal: None,
            exit_code: Some(0),
            timed_out: false,
            cancelled: false,
            left_running: false,
        };
        assert_eq!(complete_lines(&out("a\nb", 0)), ("a\nb".to_owned(), false));
        assert_eq!(complete_lines(&out("a\nb", 9)), ("a\n".to_owned(), true));
        assert_eq!(
            complete_lines(&out("a\nb\n", 9)),
            ("a\nb\n".to_owned(), true)
        );
        assert_eq!(complete_lines(&out("ab", 9)), (String::new(), true));
    }
}
