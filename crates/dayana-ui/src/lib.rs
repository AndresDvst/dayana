//! Cliente de terminal `dayana-ui --send` (F1-U10, RF-08.4, RNF-04).

use std::path::{Path, PathBuf};

/// Rol de la señal `Message` con el texto del usuario.
pub const ROLE_USER: &str = "user";
/// Rol de la señal `Message` con la respuesta.
pub const ROLE_ASSISTANT: &str = "assistant";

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

/// Uso incorrecto de la línea de comandos.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("uso incorrecto")]
pub struct UsageError;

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
    #[error("uso incorrecto")]
    Usage,
}

/// Analiza `--send [--new] <texto>`; el texto puede empezar por `-`.
pub fn parse_args(args: impl IntoIterator<Item = String>) -> Result<Command, UsageError> {
    let mut args = args.into_iter();
    if args.next().as_deref() != Some("--send") {
        return Err(UsageError);
    }
    let mut text = args.next().ok_or(UsageError)?;
    let new_session = text == "--new";
    if new_session {
        text = args.next().ok_or(UsageError)?;
    }
    if args.next().is_some() || text.trim().is_empty() {
        return Err(UsageError);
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

/// Quita los caracteres de control (C0 salvo `\n` y `\t`, DEL y C1), para que el texto del
/// modelo no pueda mandar secuencias ANSI u OSC a la terminal.
pub fn strip_controls(text: &str) -> String {
    // `is_control` es exactamente U+0000–U+001F y U+007F–U+009F.
    text.chars()
        .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
        .collect()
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
