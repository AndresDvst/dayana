//! Cliente de terminal `dayana-ui --send` (F1-U10, RF-08.4, RNF-04).

use std::io;
use std::os::fd::BorrowedFd;
use std::path::{Path, PathBuf};

use dayana_common::dbus_api::{ApprovalWire, KIND_NORMAL, KIND_SUDO, ROLE_ASSISTANT, ROLE_USER};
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
// shortcut: la regla de "texto no vacío" solo la aplica `parse_args`; en F4 hará falta un constructor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    Send { text: String, new_session: bool },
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
    #[error("Dayana no respondió en 5 minutos")]
    Timeout,
    /// Uso incorrecto de la línea de comandos.
    #[error("uso incorrecto")]
    Usage,
}

/// Analiza `--send [--new] <texto>`; el texto puede empezar por `-`.
pub fn parse_args(args: impl IntoIterator<Item = String>) -> Result<Command, ClientError> {
    let mut args = args.into_iter();
    if args.next().as_deref() != Some("--send") {
        return Err(ClientError::Usage);
    }
    let mut text = args.next().ok_or(ClientError::Usage)?;
    let new_session = text == "--new";
    if new_session {
        text = args.next().ok_or(ClientError::Usage)?;
    }
    if args.next().is_some() || text.trim().is_empty() {
        return Err(ClientError::Usage);
    }
    Ok(Command::Send { text, new_session })
}

/// Texto de ayuda que se muestra con un uso incorrecto.
pub fn usage() -> &'static str {
    "uso: dayana-ui --send [--new] \"<texto>\"\n  \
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
// shortcut: dos clientes que envían exactamente el mismo texto a la misma sesión a la vez pueden cruzar las respuestas; se arregla con un id por turno en la señal (F4).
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

/// Qué hace `--send` ante la aprobación pendiente que anuncia el demonio (F2-U05a, RF-05.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApprovalPlan {
    /// Mostrar el texto y preguntar «¿Apruebas? [s/N]» en la terminal.
    Ask,
    /// Responder `Reject` con un aviso: no hay una persona que pueda contestar.
    Reject,
    /// `sudo`: solo la ventana de administrador contesta; se avisa y no se pregunta.
    WaitForSudoWindow,
}

/// Decide qué hacer según el tipo ([`KIND_NORMAL`] o [`KIND_SUDO`]) y si stdin es una terminal.
/// Aprobar exige un gesto humano: sin TTY, o con un tipo desconocido, se rechaza (falla cerrado).
pub fn plan_for(kind: &str, stdin_is_tty: bool) -> ApprovalPlan {
    match (kind, stdin_is_tty) {
        (KIND_SUDO, _) => ApprovalPlan::WaitForSudoWindow,
        (KIND_NORMAL, true) => ApprovalPlan::Ask,
        _ => ApprovalPlan::Reject,
    }
}

/// Lo que hace `--send` con un valor de la propiedad `Approval`. Los textos ya van sin
/// caracteres de control.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    /// Ninguna pendiente (id 0) o la misma que ya se atendió: no se pregunta dos veces.
    Ignore,
    /// Preguntar con este texto.
    Ask(String),
    /// Responder `Reject` y avisar con este motivo.
    Reject(String),
    /// `sudo`: avisar con este texto y no responder.
    WaitForSudoWindow(String),
}

/// Siguiente paso según [`plan_for`]. `last_id` es la última aprobación atendida (0 si ninguna).
pub fn next_step(view: &ApprovalWire, last_id: u64, stdin_is_tty: bool) -> Step {
    if view.id == 0 || view.id == last_id {
        return Step::Ignore;
    }
    let title = strip_controls(&view.title);
    match plan_for(&view.kind, stdin_is_tty) {
        ApprovalPlan::Ask => Step::Ask(prompt_text(&view.title, &view.detail)),
        ApprovalPlan::Reject => {
            let why = if stdin_is_tty {
                "es de un tipo desconocido"
            } else {
                "stdin no es una terminal"
            };
            Step::Reject(format!("se rechaza «{title}»: {why}"))
        }
        ApprovalPlan::WaitForSudoWindow => Step::WaitForSudoWindow(format!(
            "«{title}» necesita permisos de administrador. Revisa la ventana de administrador."
        )),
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

/// Una línea de `fd`, sin el `\n`, leída de byte en byte y sin búfer propio: lo que venga detrás
/// sigue en el fd para que `tcflush` lo descarte, y nada leído antes contesta otra pregunta
/// (SEC M3). `None` es el fin de la entrada, aunque quede texto a medias: sin Intro no hay
/// respuesta. En una terminal, el kernel limita la línea a 4 KiB.
pub fn read_line_unbuffered(fd: BorrowedFd<'_>) -> io::Result<Option<String>> {
    let mut line = Vec::new();
    let mut byte = [0u8; 1];
    loop {
        match rustix::io::read(fd, &mut byte[..]) {
            Ok(0) => return Ok(None),
            Ok(_) if byte == *b"\n" => {
                // Un byte no UTF-8 queda como U+FFFD y ya no es «s»: se rechaza.
                return Ok(Some(String::from_utf8_lossy(&line).into_owned()));
            }
            Ok(_) => line.extend_from_slice(&byte),
            Err(rustix::io::Errno::INTR) => {}
            Err(e) => return Err(e.into()),
        }
    }
}

/// `true` solo para «s», «si» o «sí», sin importar mayúsculas ni espacios alrededor. Todo lo
/// demás (vacío, «n», «y», «sí.») es no.
pub fn approves(answer: &str) -> bool {
    matches!(answer.trim().to_lowercase().as_str(), "s" | "si" | "sí")
}

/// Lo que se muestra antes de preguntar: título y detalle sin caracteres de control (vienen del
/// demonio, pero pueden llevar texto del modelo) y, al final, «¿Apruebas? [s/N]». El detalle va
/// entero, sin recortar (G2 de F2-U04).
pub fn prompt_text(title: &str, detail: &str) -> String {
    format!(
        "{}\n{}\n¿Apruebas? [s/N] ",
        strip_controls(title),
        strip_controls(detail)
    )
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
        | ClientError::Timeout => 1,
    }
}
