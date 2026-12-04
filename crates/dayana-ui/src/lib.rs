//! Cliente de terminal `dayana-ui --send` (F1-U10, RF-08.4, RNF-04) y las partes puras, sin GTK,
//! de la ventana `--sudo` (F2-U12, RF-05.5). Las de la ventana de Dayana están en `view`.

// GTK y D-Bus de sesión solo existen aquí en Linux; en otros SO el crate queda vacío (ADR-62).
#![cfg(target_os = "linux")]

use std::path::{Path, PathBuf};

use dayana_common::dbus_api::{
    ApprovalWire, DayanaProxy, KIND_NORMAL, KIND_SUDO, ROLE_ASSISTANT, ROLE_USER,
};
use dayana_common::is_control_or_bidi;

/// Señal `Message` recibida del demonio.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Signal {
    /// Nombre único del emisor en el bus.
    pub sender: String,
    pub session: u64,
    /// `ROLE_USER` o `ROLE_ASSISTANT`.
    pub role: String,
    pub text: String,
}

/// Orden pedida en la línea de comandos; solo la construye `parse_args`.
// shortcut: la regla de «texto no vacío» está en `parse_args` (con `sendable`),
// y la ventana la aplica con `sendable`;
// un constructor de `Send` si otro sitio llega a construirlo.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    /// Sin argumentos: la ventana de Dayana.
    Window,
    Send {
        text: String,
        new_session: bool,
    },
    /// `--sudo <id>`: ventana de administrador para la aprobación `sudo` con ese id.
    Sudo {
        id: std::num::NonZeroU64,
    },
}

/// Errores del cliente, con su código de salida. El `Display` es el texto para el usuario.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ClientError {
    #[error("Dayana no está activa")]
    NotRunning,
    #[error("el proceso que responde como Dayana no es el binario de Dayana")]
    Impostor,
    #[error(
        "el bus no dio credenciales completas (PID o uid) del proceso que responde como Dayana; no se puede verificar"
    )]
    IncompleteCredentials,
    #[error("{0}")]
    Dbus(String),
    #[error("el turno terminó pero la respuesta no llegó; mira el registro del demonio")]
    NoReply,
    /// El demonio negó `Approve` o `Reject` a esta ventana (F4-U09, ADR-28): no la abrió la isla.
    #[error("Esta ventana no se abrió desde la isla: ciérrala y vuelve a abrirla desde la isla")]
    Unauthorized,
    /// El demonio no pudo comprobar quién era esta ventana (F4-U09, SF 2): se puede reintentar.
    #[error("Dayana no pudo comprobar la ventana; inténtalo de nuevo")]
    Unverified,
    /// La orden salió pero Dayana no contestó en el plazo: pudo aplicarse o no.
    #[error("Dayana no confirmó en {secs} s; revisa si se aplicó")]
    Unconfirmed { secs: u64 },
    /// Uso incorrecto de la línea de comandos.
    #[error("uso incorrecto")]
    Usage,
}

/// Analiza nada (la ventana), `--send [--new] <texto>` (el texto puede empezar por `-`) o
/// `--sudo <id>`.
pub fn parse_args(args: impl IntoIterator<Item = String>) -> Result<Command, ClientError> {
    let mut args = args.into_iter();
    let first = args.next();
    if first.is_none() {
        return Ok(Command::Window);
    }
    if first.as_deref() == Some("--sudo") {
        let id = args.next().ok_or(ClientError::Usage)?;
        if args.next().is_some() {
            return Err(ClientError::Usage);
        }
        return sudo_id(&id).map(|id| Command::Sudo { id });
    }
    if first.as_deref() != Some("--send") {
        return Err(ClientError::Usage);
    }
    let mut text = args.next().ok_or(ClientError::Usage)?;
    let new_session = text == "--new";
    if new_session {
        text = args.next().ok_or(ClientError::Usage)?;
    }
    if args.next().is_some() || sendable(&text).is_none() {
        return Err(ClientError::Usage);
    }
    Ok(Command::Send { text, new_session })
}

/// El id de `--sudo`: solo dígitos ASCII (`parse` admitiría `+5`), distinto de cero y dentro de
/// `u64`. Lo pasa el demonio; cualquier otra cosa es un error de uso.
fn sudo_id(arg: &str) -> Result<std::num::NonZeroU64, ClientError> {
    if arg.is_empty() || !arg.bytes().all(|b| b.is_ascii_digit()) {
        return Err(ClientError::Usage);
    }
    // Los dígitos ya están comprobados: solo falla con 0 o con un número que no cabe.
    arg.parse().map_err(|_| ClientError::Usage)
}

/// Texto de ayuda que se muestra con un uso incorrecto.
pub fn usage() -> &'static str {
    "uso: dayana-ui [--send [--new] \"<texto>\"]\n  \
     (nada)  abre la ventana de Dayana\n  \
     --send  envía el texto a Dayana e imprime su respuesta\n  \
     --new   empieza una conversación nueva"
}

/// Compara uid y ejecutable del dueño del nombre con los esperados. Sin uid no se puede
/// verificar, y también se rechaza.
pub fn owner_is_dayana(
    owner_uid: Option<u32>,
    my_uid: u32,
    owner_exe: &Path,
    expected: &Path,
) -> Result<(), ClientError> {
    match owner_uid {
        None => Err(ClientError::IncompleteCredentials),
        Some(uid) if uid == my_uid && owner_exe == expected => Ok(()),
        Some(_) => Err(ClientError::Impostor),
    }
}

/// El demonio esperado: `dayana` junto a nuestro ejecutable.
pub fn expected_daemon(my_exe: &Path) -> Option<PathBuf> {
    my_exe.parent().map(|dir| dir.join("dayana"))
}

/// Texto del primer mensaje del asistente de esa sesión y de ese emisor.
pub fn pick_reply<'a>(messages: &'a [Signal], owner: &str, session: u64) -> Option<&'a str> {
    messages
        .iter()
        .find(|m| m.sender == owner && m.session == session && m.role == ROLE_ASSISTANT)
        .map(|m| m.text.as_str())
}

/// La respuesta a `text`: la primera del asistente tras su última señal de usuario en esa
/// sesión, porque otro cliente de la misma sesión pudo recibir antes la suya. El demonio emite
/// siempre la del usuario antes; si falta, se perdió y no se adivina. Vacía cuenta como ausente.
// shortcut: dos clientes que envían exactamente el mismo texto a la misma sesión a la vez pueden cruzar las respuestas; poner un id por turno en la señal si dos `--send` a la vez en la misma sesión cruzan respuestas en uso real (F4.13 lo descartó).
pub fn reply_to<'a>(
    messages: &'a [Signal],
    owner: &str,
    session: u64,
    text: &str,
) -> Option<&'a str> {
    let start = messages.iter().rposition(|m| {
        m.sender == owner && m.session == session && m.role == ROLE_USER && m.text == text
    })?;
    pick_reply(&messages[start..], owner, session).filter(|reply| !reply.trim().is_empty())
}

/// Quita los caracteres de [`is_control_or_bidi`] salvo `\n` y `\t`: el texto de fuera no puede
/// mandar secuencias ANSI u OSC a la terminal ni cambiar con marcas bidi el orden visible.
pub fn strip_controls(text: &str) -> String {
    text.chars()
        .filter(|c| !is_control_or_bidi(*c) || matches!(c, '\n' | '\t'))
        .collect()
}

/// Lo que hace `--send` con un valor de la propiedad `Approval` (F4-U09, RF-05.4, P-26): solo
/// avisa, nunca responde. Aprueban la isla, la ventana o la voz; un pty puede falsificar una TTY
/// (R-22). Los textos son fijos: nada que venga del demonio llega a la terminal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    /// Ninguna pendiente (id 0) o la misma que ya se avisó: no se avisa dos veces.
    Ignore,
    /// Avisar con este texto y seguir esperando.
    Notice(String),
}

/// Siguiente paso según el tipo ([`KIND_NORMAL`] o [`KIND_SUDO`]), con lo que falta para que
/// caduque desde `now` (segundos Unix). `last_id` es la última aprobación avisada (0 si ninguna).
pub fn next_step(view: &ApprovalWire, last_id: u64, now: i64) -> Step {
    if view.id == 0 || view.id == last_id {
        return Step::Ignore;
    }
    let text = match view.kind.as_str() {
        // La voz puede estar silenciada, sorda o apagada: no se promete (M6 de la G2 de cierre de F4).
        KIND_NORMAL => "Apruébalo en la isla, en la ventana o di «sí» / «no» si la voz está activa",
        KIND_SUDO => "Revisa la ventana de administrador",
        // Sin cuenta atrás: nadie puede contestarla desde aquí.
        _ => return Step::Notice(UNKNOWN_KIND_NOTICE.to_owned()),
    };
    Step::Notice(format!("{text} ({})", expires_in(view.expires_at, now)))
}

/// El aviso de `--send` ante una aprobación de un tipo que no conoce.
pub const UNKNOWN_KIND_NOTICE: &str =
    "Tipo de aprobación desconocido: no se puede responder; caducará sola";

/// «caduca en 2 min» o «caduca en 40 s»; los minutos se redondean hacia arriba.
fn expires_in(expires_at: i64, now: i64) -> String {
    match expires_at.saturating_sub(now).max(0) {
        0 => "caduca ya".to_owned(),
        left @ 1..60 => format!("caduca en {left} s"),
        left => format!("caduca en {} min", (left + 59) / 60),
    }
}

/// Segundos Unix de ahora. Un reloj anterior a 1970 da 0 y uno que no cabe, el máximo: la cuenta
/// atrás de `--send` solo informa (el plazo lo lleva el demonio) y no aprueba ni rechaza nada.
pub fn now_unix() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

/// `Approve` o `Reject` de la aprobación `id`; `true` si esta respuesta la resolvió. Cada ventana
/// traduce el error a su manera. `--send` no la usa: no aprueba nada (F4-U09).
pub async fn respond(proxy: &DayanaProxy<'_>, id: u64, approve: bool) -> zbus::Result<bool> {
    if approve {
        proxy.approve(id).await
    } else {
        proxy.reject(id).await
    }
}

/// Aviso tras responder: `None` si la respuesta resolvió la pendiente. El demonio da `false` sin
/// decir por qué, así que el texto no adivina la causa.
pub fn outcome_text(sent: &Result<bool, ClientError>) -> Option<String> {
    match sent {
        Ok(true) => None,
        Ok(false) => {
            Some("tu respuesta no se aplicó (caducó, ya tenía respuesta o no te tocaba)".to_owned())
        }
        Err(e) => Some(format!(
            "tu respuesta no llegó a Dayana ({e}); el turno puede seguir en el demonio"
        )),
    }
}

/// Código de salida del proceso para cada error: 2 si es de uso, 1 para el resto.
pub fn exit_code(e: &ClientError) -> u8 {
    match e {
        ClientError::Usage => 2,
        ClientError::NotRunning
        | ClientError::Impostor
        | ClientError::IncompleteCredentials
        | ClientError::Dbus(_)
        | ClientError::NoReply
        | ClientError::Unauthorized
        | ClientError::Unverified
        | ClientError::Unconfirmed { .. } => 1,
    }
}

/// Retardo antes de poder pulsar «Ejecutar».
pub const RUN_DELAY: std::time::Duration = std::time::Duration::from_millis(1500);

/// `true` si ya pasó [`RUN_DELAY`]: antes no se puede aprobar.
pub fn run_enabled(elapsed: std::time::Duration) -> bool {
    elapsed >= RUN_DELAY
}

/// Lo que el usuario hace en la ventana de `sudo`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowAction {
    /// Pulsar «Ejecutar».
    Run,
    /// Pulsar «Cancelar».
    Cancel,
    /// Cerrar la ventana: la X, Escape o el gestor de ventanas.
    Close,
}

/// Qué responde la ventana ante `action`. `Some(true)` aprueba, `Some(false)` rechaza y `None` no
/// hace nada. Cancelar y cerrar siempre rechazan. «Ejecutar» solo aprueba con la ventana activa y
/// tras [`RUN_DELAY`] desde su última activación (`since_active`; `None` si no está activa): el
/// clic que la trae al frente no puede caer sobre un «Ejecutar» ya armado (SEC M1 de F2-U12).
pub fn decision_for(
    action: WindowAction,
    active: bool,
    since_active: Option<std::time::Duration>,
) -> Option<bool> {
    match action {
        WindowAction::Cancel | WindowAction::Close => Some(false),
        WindowAction::Run => (active && since_active.is_some_and(run_enabled)).then_some(true),
    }
}

/// «Caduca en m:ss» con los segundos que faltan (mínimo 0), en segundos Unix.
pub fn expiry_text(expires_at: i64, now: i64) -> String {
    let left = expires_at.saturating_sub(now).max(0);
    format!("Caduca en {}:{:02}", left / 60, left % 60)
}

/// Como [`strip_controls`], y además `\n` y `\t` pasan a espacio.
pub fn one_line(s: &str) -> String {
    strip_controls(s)
        .chars()
        .map(|c| if matches!(c, '\n' | '\t') { ' ' } else { c })
        .collect()
}

/// Título de la sección de paquetes según el verbo (`install`, `remove`/`purge`) del comando.
/// Mira el primer verbo tras el programa, como hace el demonio al sacar los paquetes; un
/// programa que se llame como el verbo no cuenta.
pub fn packages_heading(argv: &str) -> &'static str {
    argv.split_whitespace()
        .skip(1)
        .find_map(|token| match token {
            "install" => Some("Qué va a instalar"),
            "remove" | "purge" => Some("Qué va a quitar"),
            _ => None,
        })
        .unwrap_or("Paquetes")
}

/// Nota bajo la lista de paquetes.
pub fn packages_note(n: usize) -> String {
    if n == 1 {
        "1 paquete · sacado del propio comando".to_owned()
    } else {
        format!("{n} paquetes · sacados del propio comando")
    }
}

/// `true` solo si la aprobación es de tipo `sudo` y es la que esta ventana debe atender.
pub fn is_own_sudo(id: u64, kind: &str, own: std::num::NonZeroU64) -> bool {
    id == own.get() && kind == KIND_SUDO
}

mod view;
pub use view::*;
